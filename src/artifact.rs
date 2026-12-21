//! What a back end returns for one definition, instance and target (docs/design.md, choices 5 to 10), and
//! what a writer such as `link` puts in a file. Everything lives in a few flat arrays shared by all
//! artifacts; an artifact is a row of ranges into them. See docs/link.md.

use std::fmt;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;

/// A symbol in one `Symbols` table. Like `DefId`, it means nothing outside this process: a stored
/// artifact has to write names (#13).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SymbolId(u32);

impl SymbolId {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// Where a symbol's definition comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// An artifact.
    Rok,
    /// A function in the system's C library, libSystem on macOS.
    System,
}

#[derive(Clone, Copy, Debug)]
struct Symbol {
    name: u32,
    len: u32,
    origin: Origin,
}

/// Names to ids. The names are one array, each followed by a NUL, so a writer copies it whole.
#[derive(Clone, Debug)]
pub struct Symbols {
    text: Vec<u8>,
    rows: Vec<Symbol>,
    index: NameIndex,
}

impl Default for Symbols {
    fn default() -> Self {
        // Offset 0 is the empty name.
        Self { text: vec![0], rows: Vec::new(), index: NameIndex::default() }
    }
}

impl Symbols {
    pub fn new() -> Self {
        Self::default()
    }

    /// The id of `name`, new or not. A name is what the file's symbol table shows, so on macOS a C function
    /// starts with `_`. It has one origin.
    pub fn intern(&mut self, name: &str, origin: Origin) -> Result<SymbolId, ArtifactError> {
        if name.is_empty() || name.contains('\0') {
            return Err(ArtifactError::BadName);
        }
        let hash = hash_name(name.as_bytes());
        if let Some(i) = self.index.find(hash, |i| self.name(SymbolId(i)) == name) {
            let known = self.rows.get(i as usize).map(|s| s.origin);
            return if known == Some(origin) { Ok(SymbolId(i)) } else { Err(ArtifactError::TwoOrigins) };
        }
        let id = fit(self.rows.len())?;
        let row = Symbol { name: fit(self.text.len())?, len: fit(name.len())?, origin };
        fit(self.text.len().saturating_add(name.len()).saturating_add(1))?;
        self.text.extend_from_slice(name.as_bytes());
        self.text.push(0);
        self.rows.push(row);
        self.index.insert(hash, id);
        Ok(SymbolId(id))
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The name, or `"?"` for an id of another table.
    pub fn name(&self, id: SymbolId) -> &str {
        let range = self.rows.get(id.index()).map(|s| s.name as usize..(s.name as usize).saturating_add(s.len as usize));
        range.and_then(|r| self.text.get(r)).and_then(|b| std::str::from_utf8(b).ok()).unwrap_or("?")
    }

    /// The symbols the system defines, in the order they were interned.
    pub fn imports(&self) -> impl Iterator<Item = SymbolId> + '_ {
        (0u32..).zip(&self.rows).filter(|(_, s)| s.origin == Origin::System).map(|(i, _)| SymbolId(i))
    }

    pub fn origin(&self, id: SymbolId) -> Option<Origin> {
        self.rows.get(id.index()).map(|s| s.origin)
    }

    /// All names, each followed by a NUL, after a first NUL.
    pub(crate) fn text(&self) -> &[u8] {
        &self.text
    }

    /// Where `id`'s name starts in `text`.
    pub(crate) fn name_offset(&self, id: SymbolId) -> Option<u32> {
        self.rows.get(id.index()).map(|s| s.name)
    }
}

pub(crate) fn hash_name(name: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    name.hash(&mut h);
    h.finish()
}

/// An open-addressing table of indices into names kept elsewhere, so a name is stored once.
#[derive(Clone, Debug, Default)]
pub(crate) struct NameIndex {
    /// A name's hash and its index; the length is a power of two, or zero.
    slots: Vec<Option<(u64, u32)>>,
    used: usize,
}

impl NameIndex {
    /// The slots to try for `hash`, in order.
    fn probe(&self, hash: u64) -> impl Iterator<Item = usize> + use<> {
        let len = self.slots.len();
        let first = usize::try_from(hash & 0xffff_ffff).unwrap_or(0);
        (0..len).map(move |i| first.wrapping_add(i) & len.wrapping_sub(1))
    }

    pub(crate) fn find(&self, hash: u64, is: impl Fn(u32) -> bool) -> Option<u32> {
        for slot in self.probe(hash) {
            match self.slots.get(slot).copied().flatten() {
                Some((h, i)) if h == hash && is(i) => return Some(i),
                Some(_) => {}
                None => return None,
            }
        }
        None
    }

    pub(crate) fn insert(&mut self, hash: u64, index: u32) {
        if self.used >= self.slots.len() / 2 {
            let bigger = vec![None; self.slots.len().saturating_mul(2).max(64)];
            for (h, i) in std::mem::replace(&mut self.slots, bigger).into_iter().flatten() {
                self.place(h, i);
            }
        }
        self.place(hash, index);
        self.used = self.used.saturating_add(1);
    }

    fn place(&mut self, hash: u64, index: u32) {
        let free = self.probe(hash).find(|&s| self.slots.get(s).is_some_and(Option::is_none));
        if let Some(slot) = free.and_then(|s| self.slots.get_mut(s)) {
            *slot = Some((hash, index));
        }
    }
}

/// What an artifact's bytes are. GPU code and debug data will be more kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ArtifactKind {
    /// A function's machine code for the executable.
    Code,
    /// Constant data. Holds no pointers: there is no relocation for one yet.
    ReadOnlyData,
}

/// A place in an artifact's bytes that depends on where a symbol ends up. On aarch64 each is one instruction,
/// whose address field the writer fills in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reloc {
    /// From the artifact's first byte.
    pub offset: u32,
    pub kind: RelocKind,
    pub target: SymbolId,
    /// Bytes past the symbol.
    pub addend: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelocKind {
    /// A call or tail call: `bl` or `b` on aarch64.
    Call,
    /// The 4 KiB page of an address: `adrp`.
    Page,
    /// The rest of the address: `add`, or a load or store with an unsigned offset, scaled by its size.
    PageOffset,
}

/// A resource a GPU kernel's parameter is bound to. Machine code has none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    pub parameter: u32,
    pub slot: u32,
    pub writable: bool,
}

/// From `code` on, the bytes come from the source at `source`. Both count from the definition's start, so
/// moving a definition changes nothing here, and no path is held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceMark {
    pub code: u32,
    pub source: u32,
}

/// How a function sets its frame up, for the call-frame tables that crash reporters read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Prologue {
    /// The offset from which the frame pointer is this function's.
    pub frame_at: u32,
    /// The offset after the last instruction of the prologue.
    pub end: u32,
    /// Callee-saved registers stored directly below the frame record, in this order. On aarch64 a bit is a
    /// pair, numbered as in Apple's compact unwind format: 0 to 4 are x19/x20 to x27/x28, 8 to 11 are
    /// d8/d9 to d14/d15.
    pub saved: u16,
}

/// One artifact: what a back end hands to `Artifacts::push`, and what `Artifacts::get` gives back.
#[derive(Clone, Copy, Debug)]
pub struct Artifact<'a> {
    pub symbol: SymbolId,
    pub kind: ArtifactKind,
    /// A power of two.
    pub align: u32,
    /// Position-independent: only `relocs` depend on where they go.
    pub bytes: &'a [u8],
    pub relocs: &'a [Reloc],
    pub bindings: &'a [Binding],
    /// In order of `code`.
    pub source_map: &'a [SourceMark],
    /// `None` for data, and for a function that makes no frame.
    pub prologue: Option<Prologue>,
    /// How far the function moves the stack pointer, the frame record included.
    pub frame_size: u32,
    /// It calls through a pointer, so `calls` isn't everything.
    pub calls_indirectly: bool,
}

impl<'a> Artifact<'a> {
    /// The functions it calls by name, one for each call. They are the `Call` relocations, so the list can't
    /// disagree with the code.
    pub fn calls(&self) -> impl Iterator<Item = SymbolId> + 'a {
        self.relocs.iter().filter(|r| r.kind == RelocKind::Call).map(|r| r.target)
    }

    /// It calls itself. Recursion through other functions shows only in the graph of `calls`.
    pub fn calls_itself(&self) -> bool {
        self.calls().any(|s| s == self.symbol)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArtifactId(u32);

/// Where each array ends for one artifact; it starts where the one before ends.
#[derive(Clone, Copy, Debug, Default)]
struct Ends {
    bytes: u32,
    relocs: u32,
    bindings: u32,
    source_map: u32,
}

#[derive(Clone, Copy, Debug)]
struct Row {
    symbol: SymbolId,
    kind: ArtifactKind,
    align: u32,
    ends: Ends,
    prologue: Option<Prologue>,
    frame_size: u32,
    calls_indirectly: bool,
}

/// The artifacts of one build, in flat arrays.
#[derive(Clone, Debug, Default)]
pub struct Artifacts {
    rows: Vec<Row>,
    bytes: Vec<u8>,
    relocs: Vec<Reloc>,
    bindings: Vec<Binding>,
    source_map: Vec<SourceMark>,
}

fn part<T>(all: &[T], start: u32, end: u32) -> &[T] {
    all.get(start as usize..end as usize).unwrap_or(&[])
}

/// The end of an array of `len` once `more` is added.
fn end(len: usize, more: usize) -> Result<u32, ArtifactError> {
    fit(len.checked_add(more).ok_or(ArtifactError::TooLarge)?)
}

fn fit(n: usize) -> Result<u32, ArtifactError> {
    u32::try_from(n).map_err(|_| ArtifactError::TooLarge)
}

impl Artifacts {
    pub fn new() -> Self {
        Self::default()
    }

    /// Copies one artifact in, so a back end can reuse its buffers for the next. An error adds nothing.
    pub fn push(&mut self, a: Artifact<'_>) -> Result<ArtifactId, ArtifactError> {
        let len = fit(a.bytes.len())?;
        if !a.align.is_power_of_two() {
            return Err(ArtifactError::BadAlign);
        }
        if a.kind == ArtifactKind::Code && (len == 0 || !a.bindings.is_empty()) {
            return Err(ArtifactError::BadCode);
        }
        if a.relocs.iter().any(|r| r.offset >= len) {
            return Err(ArtifactError::BadReloc);
        }
        if a.source_map.iter().any(|m| m.code > len) || !a.source_map.is_sorted_by_key(|m| m.code) {
            return Err(ArtifactError::BadSourceMap);
        }
        if a.prologue.is_some_and(|p| p.frame_at > p.end || p.end > len) {
            return Err(ArtifactError::BadPrologue);
        }
        let id = fit(self.rows.len())?;
        let ends = Ends {
            bytes: end(self.bytes.len(), a.bytes.len())?,
            relocs: end(self.relocs.len(), a.relocs.len())?,
            bindings: end(self.bindings.len(), a.bindings.len())?,
            source_map: end(self.source_map.len(), a.source_map.len())?,
        };
        self.bytes.extend_from_slice(a.bytes);
        self.relocs.extend_from_slice(a.relocs);
        self.bindings.extend_from_slice(a.bindings);
        self.source_map.extend_from_slice(a.source_map);
        self.rows.push(Row {
            symbol: a.symbol,
            kind: a.kind,
            align: a.align,
            ends,
            prologue: a.prologue,
            frame_size: a.frame_size,
            calls_indirectly: a.calls_indirectly,
        });
        Ok(ArtifactId(id))
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn get(&self, id: ArtifactId) -> Option<Artifact<'_>> {
        let row = self.rows.get(id.0 as usize)?;
        let start = match id.0.checked_sub(1) {
            Some(before) => self.rows.get(before as usize)?.ends,
            None => Ends::default(),
        };
        Some(self.view(start, row))
    }

    fn view(&self, start: Ends, row: &Row) -> Artifact<'_> {
        Artifact {
            symbol: row.symbol,
            kind: row.kind,
            align: row.align,
            bytes: part(&self.bytes, start.bytes, row.ends.bytes),
            relocs: part(&self.relocs, start.relocs, row.ends.relocs),
            bindings: part(&self.bindings, start.bindings, row.ends.bindings),
            source_map: part(&self.source_map, start.source_map, row.ends.source_map),
            prologue: row.prologue,
            frame_size: row.frame_size,
            calls_indirectly: row.calls_indirectly,
        }
    }

    /// In the order they were pushed.
    pub fn iter(&self) -> impl Iterator<Item = Artifact<'_>> {
        let mut start = Ends::default();
        self.rows.iter().map(move |row| {
            let a = self.view(start, row);
            start = row.ends;
            a
        })
    }

    /// Every artifact's symbol, kind, alignment and range in `bytes`, without the rest: what layout needs.
    pub(crate) fn sizes(&self) -> impl Iterator<Item = (SymbolId, ArtifactKind, u32, Range<u32>)> + '_ {
        let mut start = 0;
        self.rows.iter().map(move |row| {
            let range = start..row.ends.bytes;
            start = row.ends.bytes;
            (row.symbol, row.kind, row.align, range)
        })
    }
}

/// An artifact or a name that can't be right, or more than the 32-bit offsets hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArtifactError {
    BadName,
    TwoOrigins,
    BadAlign,
    BadCode,
    BadReloc,
    BadSourceMap,
    BadPrologue,
    TooLarge,
}

impl fmt::Display for ArtifactError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::BadName => "a symbol's name is empty or holds a NUL",
            Self::TwoOrigins => "a symbol is both rok's and the system's",
            Self::BadAlign => "an alignment is not a power of two",
            Self::BadCode => "machine code is empty or has bindings",
            Self::BadReloc => "a relocation is outside its artifact",
            Self::BadSourceMap => "a source map is out of order or outside its artifact",
            Self::BadPrologue => "a prologue is outside its artifact",
            Self::TooLarge => "more than 4 GiB of artifacts or names",
        })
    }
}

impl std::error::Error for ArtifactError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(symbol: SymbolId, bytes: &[u8]) -> Artifact<'_> {
        Artifact {
            symbol,
            kind: ArtifactKind::Code,
            align: 4,
            bytes,
            relocs: &[],
            bindings: &[],
            source_map: &[],
            prologue: None,
            frame_size: 0,
            calls_indirectly: false,
        }
    }

    #[test]
    fn a_name_has_one_id_and_one_origin() {
        let mut s = Symbols::new();
        let ids: Vec<_> = (0..500).map(|i| s.intern(&format!("f{i}"), Origin::Rok).unwrap()).collect();
        for (i, &id) in ids.iter().enumerate() {
            assert_eq!(s.intern(&format!("f{i}"), Origin::Rok), Ok(id));
            assert_eq!(s.name(id), format!("f{i}"));
        }
        assert_eq!(s.len(), 500);
        assert_eq!(s.intern("f7", Origin::System), Err(ArtifactError::TwoOrigins));
        assert_eq!(s.intern("", Origin::Rok), Err(ArtifactError::BadName));
        assert_eq!(s.intern("a\0b", Origin::Rok), Err(ArtifactError::BadName));
        assert_eq!(s.name(SymbolId(999)), "?");
    }

    #[test]
    fn artifacts_come_back_as_pushed_and_a_refused_one_leaves_nothing() {
        let mut s = Symbols::new();
        let (f, g) = (s.intern("f", Origin::Rok).unwrap(), s.intern("g", Origin::Rok).unwrap());
        let relocs = [f, g, g].map(|target| Reloc { offset: 4, kind: RelocKind::Call, target, addend: 0 });
        let marks = [SourceMark { code: 0, source: 3 }, SourceMark { code: 4, source: 9 }];
        let prologue = Some(Prologue { frame_at: 4, end: 8, saved: 1 });
        let mut all = Artifacts::new();
        let first = all.push(code(g, &[1; 4])).unwrap();
        let full = Artifact { relocs: &relocs, source_map: &marks, prologue, frame_size: 32, calls_indirectly: true, ..code(f, &[2; 8]) };
        let second = all.push(full).unwrap();

        let refused = [
            (Artifact { align: 3, ..full }, ArtifactError::BadAlign),
            (Artifact { bytes: &[], relocs: &[], ..full }, ArtifactError::BadCode),
            (Artifact { bindings: &[Binding { parameter: 0, slot: 0, writable: true }], ..full }, ArtifactError::BadCode),
            (Artifact { bytes: &[2; 4], ..full }, ArtifactError::BadReloc),
            (Artifact { source_map: &[marks[1], marks[0]], ..full }, ArtifactError::BadSourceMap),
            (Artifact { prologue: Some(Prologue { frame_at: 0, end: 12, saved: 0 }), ..full }, ArtifactError::BadPrologue),
        ];
        for (a, why) in refused {
            assert_eq!(all.push(a), Err(why));
        }

        assert_eq!((all.len(), all.iter().count()), (2, 2));
        assert_eq!(all.get(first).unwrap().bytes, [1; 4]);
        let a = all.get(second).unwrap();
        assert_eq!((a.bytes, a.relocs, a.source_map, a.prologue), (&[2; 8][..], &relocs[..], &marks[..], prologue));
        assert_eq!(a.calls().collect::<Vec<_>>(), [f, g, g]);
        assert!(a.calls_itself() && a.calls_indirectly && a.frame_size == 32);
        assert!(!all.get(first).unwrap().calls_itself());
        assert!(all.get(ArtifactId(2)).is_none());
    }
}
