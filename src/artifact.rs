//! What a back end returns for one definition, instance and target (docs/design.md, choices 5 to 10), and
//! what a writer such as `link` puts in a file. Everything lives in a few flat arrays shared by all
//! artifacts; an artifact is a row of ranges into them. See docs/link.md.

use std::fmt;
use std::hash::{DefaultHasher, Hash, Hasher};

use crate::target::Target;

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

/// Names to ids. The names are one array. Two names in one build must be two definitions.
#[derive(Clone, Debug, Default)]
pub struct Symbols {
    text: Vec<u8>,
    rows: Vec<Symbol>,
    index: NameIndex,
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
        fit(self.text.len().saturating_add(name.len()))?;
        self.text.extend_from_slice(name.as_bytes());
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
        self.name_bytes(id).and_then(|b| std::str::from_utf8(b).ok()).unwrap_or("?")
    }

    /// The name, without the time it takes to check that it is text.
    pub(crate) fn name_bytes(&self, id: SymbolId) -> Option<&[u8]> {
        let s = self.rows.get(id.index())?;
        self.text.get(s.name as usize..(s.name as usize).checked_add(s.len as usize)?)
    }

    /// Every symbol's origin, by id.
    pub(crate) fn origins(&self) -> impl Iterator<Item = Origin> + '_ {
        self.rows.iter().map(|s| s.origin)
    }

    pub fn origin(&self, id: SymbolId) -> Option<Origin> {
        self.rows.get(id.index()).map(|s| s.origin)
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
    /// Bytes past the symbol, which must be data. For a function it must be 0, and the linker refuses any other:
    /// a patched function's code may be elsewhere, with only a branch to it at the symbol. A function reaches
    /// its own labels, a jump table's included, by `adr` or a branch, without a relocation.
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

/// From `code` on, until the next mark, the bytes come from the source at `source` in the definition `of`. That
/// is the artifact's own symbol, or the one whose body was inlined or fused into it: it needs a symbol, but not
/// an artifact. `code` counts from the artifact's start and `source` from that definition's, so moving a
/// definition changes nothing here, and no path is held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceMark {
    pub code: u32,
    pub source: u32,
    pub of: SymbolId,
}

/// How a function sets its frame up. On aarch64, once it has:
///
/// - the frame record, the caller's x29 and then x30, is the top 16 bytes of the frame: x29 points to it, and
///   the caller's stack pointer was x29 + 16;
/// - the pairs in `saved` lie directly below it, in the order of their bits, 16 bytes each, a pair's
///   lower-numbered register at the higher address: with x19/x20 alone, x19 is at x29 - 8 and x20 at x29 - 16;
/// - locals are below those, and the stack pointer is x29 + 16 - `frame_size`.
///
/// ```text
/// stp x20, x19, [sp, #-32]!
/// stp x29, x30, [sp, #16]
/// add x29, sp, #16           // frame_at: 12
/// sub sp, sp, #16            // end: 16, frame_size: 48, saved: 1
/// ```
///
/// Before `frame_at`, and in an `Epilogue`, x29 is still or again the caller's, and x30 holds the return address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Prologue {
    /// The offset after the instruction that sets the frame pointer.
    pub frame_at: u32,
    /// The offset after the last instruction of the prologue.
    pub end: u32,
    /// The callee-saved registers stored. On aarch64 a bit is a pair, numbered as in Apple's compact unwind
    /// format: 0 to 4 are x19/x20 to x27/x28, 8 to 11 are d8/d9 to d14/d15.
    pub saved: u16,
}

/// A way out of a function that has a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Epilogue {
    /// The offset after the instruction that restores the caller's frame pointer and x30.
    pub start: u32,
    /// The offset after the return or tail call.
    pub end: u32,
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
    /// In order. Empty without a prologue, and for a function that never returns.
    pub epilogues: &'a [Epilogue],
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

/// An artifact's row in one `Artifacts`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ArtifactId(u32);

/// A part of a shared array.
#[derive(Clone, Copy, Debug, Default)]
struct Span {
    start: u32,
    len: u32,
}

impl Span {
    fn of<T>(self, all: &[T]) -> &[T] {
        all.get(self.start as usize..(self.start as usize).saturating_add(self.len as usize)).unwrap_or(&[])
    }

    /// Copies `more` to the end of `all`.
    fn add<T: Copy>(all: &mut Vec<T>, more: &[T]) -> Result<Self, ArtifactError> {
        let span = Self { start: fit(all.len())?, len: fit(more.len())? };
        span.start.checked_add(span.len).ok_or(ArtifactError::TooLarge)?;
        all.extend_from_slice(more);
        Ok(span)
    }
}

#[derive(Clone, Copy, Debug)]
struct Row {
    symbol: SymbolId,
    kind: ArtifactKind,
    align: u32,
    bytes: Span,
    relocs: Span,
    bindings: Span,
    source_map: Span,
    epilogues: Span,
    prologue: Option<Prologue>,
    frame_size: u32,
    calls_indirectly: bool,
}

/// The shared arrays.
#[derive(Clone, Debug, Default)]
struct Arrays {
    bytes: Vec<u8>,
    relocs: Vec<Reloc>,
    bindings: Vec<Binding>,
    source_map: Vec<SourceMark>,
    epilogues: Vec<Epilogue>,
}

/// The artifacts of one build, all for one target, in flat arrays.
#[derive(Clone, Debug)]
pub struct Artifacts {
    target: Target,
    rows: Vec<Row>,
    arrays: Arrays,
    /// Elements of the arrays that belonged to replaced artifacts.
    dead: usize,
}

fn fit(n: usize) -> Result<u32, ArtifactError> {
    u32::try_from(n).map_err(|_| ArtifactError::TooLarge)
}

impl Arrays {
    fn len(&self) -> usize {
        [self.bytes.len(), self.relocs.len(), self.bindings.len(), self.source_map.len(), self.epilogues.len()].iter().sum()
    }

    fn add(&mut self, a: &Artifact<'_>) -> Result<Row, ArtifactError> {
        Ok(Row {
            symbol: a.symbol,
            kind: a.kind,
            align: a.align,
            bytes: Span::add(&mut self.bytes, a.bytes)?,
            relocs: Span::add(&mut self.relocs, a.relocs)?,
            bindings: Span::add(&mut self.bindings, a.bindings)?,
            source_map: Span::add(&mut self.source_map, a.source_map)?,
            epilogues: Span::add(&mut self.epilogues, a.epilogues)?,
            prologue: a.prologue,
            frame_size: a.frame_size,
            calls_indirectly: a.calls_indirectly,
        })
    }

    fn view(&self, row: &Row) -> Artifact<'_> {
        Artifact {
            symbol: row.symbol,
            kind: row.kind,
            align: row.align,
            bytes: row.bytes.of(&self.bytes),
            relocs: row.relocs.of(&self.relocs),
            bindings: row.bindings.of(&self.bindings),
            source_map: row.source_map.of(&self.source_map),
            epilogues: row.epilogues.of(&self.epilogues),
            prologue: row.prologue,
            frame_size: row.frame_size,
            calls_indirectly: row.calls_indirectly,
        }
    }
}

impl Artifact<'_> {
    fn check(&self) -> Result<(), ArtifactError> {
        let len = fit(self.bytes.len())?;
        if !self.align.is_power_of_two() {
            return Err(ArtifactError::BadAlign);
        }
        if self.kind == ArtifactKind::Code && (len == 0 || !self.bindings.is_empty()) {
            return Err(ArtifactError::BadCode);
        }
        if self.relocs.iter().any(|r| r.offset >= len) {
            return Err(ArtifactError::BadReloc);
        }
        if self.source_map.iter().any(|m| m.code > len) || !self.source_map.is_sorted_by_key(|m| m.code) {
            return Err(ArtifactError::BadSourceMap);
        }
        // Each epilogue starts after the prologue, or the epilogue before it, has ended.
        let mut before = match self.prologue {
            Some(p) if p.frame_at <= p.end && p.end <= len => p.end,
            None if self.epilogues.is_empty() => 0,
            _ => return Err(ArtifactError::BadFrame),
        };
        for e in self.epilogues {
            if e.start < before || e.end <= e.start || e.end > len {
                return Err(ArtifactError::BadFrame);
            }
            before = e.end;
        }
        Ok(())
    }

    /// How many elements of the arrays it takes.
    fn elements(&self) -> usize {
        [self.bytes.len(), self.relocs.len(), self.bindings.len(), self.source_map.len(), self.epilogues.len()].iter().sum()
    }
}

impl Artifacts {
    pub fn new(target: Target) -> Self {
        Self { target, rows: Vec::new(), arrays: Arrays::default(), dead: 0 }
    }

    pub fn target(&self) -> &Target {
        &self.target
    }

    /// Copies one artifact in, so a back end can reuse its buffers for the next. A refused one is not added.
    pub fn push(&mut self, a: Artifact<'_>) -> Result<ArtifactId, ArtifactError> {
        a.check()?;
        let id = fit(self.rows.len())?;
        let row = self.arrays.add(&a)?;
        self.rows.push(row);
        Ok(ArtifactId(id))
    }

    /// Puts a new artifact of the same symbol in the place of `id`, which stays valid, so after an edit only
    /// what changed is compiled and pushed. The old one's space is taken back once half of all is unused.
    pub fn replace(&mut self, id: ArtifactId, a: Artifact<'_>) -> Result<(), ArtifactError> {
        a.check()?;
        let old = self.get(id).ok_or(ArtifactError::NotHere)?;
        if old.symbol != a.symbol {
            return Err(ArtifactError::OtherSymbol);
        }
        let dead = old.elements();
        let new = self.arrays.add(&a)?;
        if let Some(row) = self.rows.get_mut(id.0 as usize) {
            *row = new;
        }
        self.dead = self.dead.saturating_add(dead);
        if self.dead > self.arrays.len() / 2 {
            let mut arrays = Arrays::default();
            let rows = self.rows.iter().map(|row| arrays.add(&self.arrays.view(row))).collect::<Result<_, _>>()?;
            (self.rows, self.arrays, self.dead) = (rows, arrays, 0);
        }
        Ok(())
    }

    /// Copies in every artifact of another store, whose ids mean names in `theirs`, and gives back their new ids,
    /// in order. This joins what several threads made, and brings in what was stored (docs/link.md). An
    /// error adds no artifact.
    pub fn append(&mut self, symbols: &mut Symbols, other: &Self, theirs: &Symbols) -> Result<Vec<ArtifactId>, ArtifactError> {
        if self.target != other.target {
            return Err(ArtifactError::OtherTarget);
        }
        let all = (0..fit(theirs.len())?).map(SymbolId);
        let ids = all.map(|id| symbols.intern(theirs.name(id), theirs.origin(id).ok_or(ArtifactError::NotHere)?));
        let ids: Vec<SymbolId> = ids.collect::<Result<_, _>>()?;
        let ours = |id: SymbolId| ids.get(id.index()).copied().ok_or(ArtifactError::NotHere);

        let before = self.rows.len();
        let (mut relocs, mut marks) = (Vec::new(), Vec::new());
        let mut add = |a: Artifact<'_>| {
            relocs.clear();
            marks.clear();
            for r in a.relocs {
                relocs.push(Reloc { target: ours(r.target)?, ..*r });
            }
            for m in a.source_map {
                marks.push(SourceMark { of: ours(m.of)?, ..*m });
            }
            self.push(Artifact { symbol: ours(a.symbol)?, relocs: &relocs, source_map: &marks, ..a })
        };
        let added: Result<_, _> = other.iter().map(&mut add).collect();
        if added.is_err() {
            for a in self.rows.drain(before..) {
                self.dead = self.dead.saturating_add(self.arrays.view(&a).elements());
            }
        }
        added
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn get(&self, id: ArtifactId) -> Option<Artifact<'_>> {
        self.rows.get(id.0 as usize).map(|row| self.arrays.view(row))
    }

    /// What layout needs of an artifact: its symbol, kind, alignment and size.
    pub(crate) fn outline(&self, id: ArtifactId) -> Option<(SymbolId, ArtifactKind, u32, u32)> {
        self.rows.get(id.0 as usize).map(|row| (row.symbol, row.kind, row.align, row.bytes.len))
    }

    pub(crate) fn relocs(&self, id: ArtifactId) -> &[Reloc] {
        self.rows.get(id.0 as usize).map_or(&[], |row| row.relocs.of(&self.arrays.relocs))
    }

    pub(crate) fn bytes(&self, id: ArtifactId) -> &[u8] {
        self.rows.get(id.0 as usize).map_or(&[], |row| row.bytes.of(&self.arrays.bytes))
    }

    /// In the order they were pushed.
    pub fn iter(&self) -> impl Iterator<Item = Artifact<'_>> {
        self.rows.iter().map(|row| self.arrays.view(row))
    }

    /// All ids, in the order they were pushed.
    pub fn ids(&self) -> impl Iterator<Item = ArtifactId> + use<> {
        (0..u32::try_from(self.rows.len()).unwrap_or(u32::MAX)).map(ArtifactId)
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
    BadFrame,
    /// The id is another store's.
    NotHere,
    /// A replacement is for another symbol.
    OtherSymbol,
    /// Two stores are for two targets.
    OtherTarget,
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
            Self::BadFrame => "a prologue or epilogue is out of order or outside its artifact",
            Self::NotHere => "an id is not from this store",
            Self::OtherSymbol => "a replacement has another symbol",
            Self::OtherTarget => "the artifacts are for two targets",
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
            epilogues: &[],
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
        let marks = [SourceMark { code: 0, source: 3, of: f }, SourceMark { code: 4, source: 9, of: g }];
        let epilogues = [Epilogue { start: 8, end: 12 }];
        let prologue = Some(Prologue { frame_at: 4, end: 8, saved: 1 });
        let mut all = Artifacts::new(Target::AARCH64_MACOS);
        let first = all.push(code(g, &[1; 4])).unwrap();
        let full = Artifact {
            relocs: &relocs,
            source_map: &marks,
            prologue,
            epilogues: &epilogues,
            frame_size: 32,
            calls_indirectly: true,
            ..code(f, &[2; 12])
        };
        let second = all.push(full).unwrap();

        let refused = [
            (Artifact { align: 3, ..full }, ArtifactError::BadAlign),
            (Artifact { bytes: &[], relocs: &[], ..full }, ArtifactError::BadCode),
            (Artifact { bindings: &[Binding { parameter: 0, slot: 0, writable: true }], ..full }, ArtifactError::BadCode),
            (Artifact { bytes: &[2; 4], ..full }, ArtifactError::BadReloc),
            (Artifact { bytes: &[2; 8], ..full }, ArtifactError::BadFrame),
            (Artifact { epilogues: &[Epilogue { start: 4, end: 12 }], ..full }, ArtifactError::BadFrame),
            (Artifact { epilogues: &[epilogues[0]; 2], ..full }, ArtifactError::BadFrame),
            (Artifact { prologue: None, ..full }, ArtifactError::BadFrame),
            (Artifact { source_map: &[marks[1], marks[0]], ..full }, ArtifactError::BadSourceMap),
            (Artifact { prologue: Some(Prologue { frame_at: 0, end: 13, saved: 0 }), ..full }, ArtifactError::BadFrame),
        ];
        for (a, why) in refused {
            assert_eq!(all.push(a), Err(why));
        }

        assert_eq!((all.len(), all.iter().count()), (2, 2));
        assert_eq!(all.get(first).unwrap().bytes, [1; 4]);
        let a = all.get(second).unwrap();
        assert_eq!((a.bytes, a.relocs, a.source_map, a.prologue), (&[2; 12][..], &relocs[..], &marks[..], prologue));
        assert_eq!(a.calls().collect::<Vec<_>>(), [f, g, g]);
        assert!(a.calls_itself() && a.calls_indirectly && a.frame_size == 32);
        assert!(!all.get(first).unwrap().calls_itself());
        assert!(all.get(ArtifactId(2)).is_none());
    }
    /// Everything a store says, by name, so that two stores can be compared.
    fn say(symbols: &Symbols, all: &Artifacts) -> Vec<String> {
        let name = |id| symbols.name(id).to_string();
        let one = |a: Artifact<'_>| {
            let relocs: Vec<_> = a.relocs.iter().map(|r| (r.offset, r.kind, name(r.target), r.addend)).collect();
            let marks: Vec<_> = a.source_map.iter().map(|m| (m.code, m.source, name(m.of))).collect();
            format!("{} {:?} {relocs:?} {marks:?} {:?} {:?}", name(a.symbol), a.bytes, a.prologue, a.epilogues)
        };
        all.iter().map(one).collect()
    }

    /// Artifacts of the functions `from` to `to`, each of which calls the next and has a mark of the one before.
    fn made(from: u8, to: u8) -> (Symbols, Artifacts) {
        let (mut s, mut all) = (Symbols::new(), Artifacts::new(Target::AARCH64_MACOS));
        for i in from..to {
            let mut id = |i: u8| s.intern(&format!("f{i}"), Origin::Rok).unwrap();
            let (before, own, next) = (id(i.saturating_sub(1)), id(i), id(i + 1));
            let relocs = [Reloc { offset: 0, kind: RelocKind::Call, target: next, addend: 0 }];
            let source_map = [SourceMark { code: 0, source: 1, of: own }, SourceMark { code: 4, source: 2, of: before }];
            all.push(Artifact { relocs: &relocs, source_map: &source_map, ..code(own, &[i; 8]) }).unwrap();
        }
        (s, all)
    }

    #[test]
    fn parts_made_apart_and_joined_in_order_are_what_one_thread_makes() {
        let (one, all) = made(0, 9);
        let (mut s, mut joined) = (Symbols::new(), Artifacts::new(Target::AARCH64_MACOS));
        let mut ids = Vec::new();
        for (from, to) in [(0, 4), (4, 5), (5, 5), (5, 9)] {
            let (theirs, part) = made(from, to);
            ids.extend(joined.append(&mut s, &part, &theirs).unwrap());
        }
        assert_eq!(say(&s, &joined), say(&one, &all));
        assert_eq!(ids, all.ids().collect::<Vec<_>>());

        // One name that is the system's here, and a store for another target.
        let (mut other, mut empty) = (Symbols::new(), Artifacts::new(Target::AARCH64_MACOS));
        other.intern("f3", Origin::System).unwrap();
        assert_eq!(empty.append(&mut other, &all, &one), Err(ArtifactError::TwoOrigins));
        // Ids that `theirs` doesn't have.
        assert_eq!(empty.append(&mut Symbols::new(), &all, &Symbols::new()), Err(ArtifactError::NotHere));
        let mut linux = Artifacts::new(Target { page_size: 0x1000, ..Target::AARCH64_MACOS });
        assert_eq!(linux.append(&mut Symbols::new(), &all, &one), Err(ArtifactError::OtherTarget));
        assert!(empty.is_empty() && linux.is_empty());
    }

    #[test]
    fn a_replaced_artifact_keeps_its_id_and_the_old_ones_space_is_taken_back() {
        let (s, mut all) = made(0, 9);
        let before = say(&s, &all);
        let (id, other) = (all.ids().nth(4).unwrap(), all.ids().nth(5).unwrap());
        let (symbol, size) = (all.get(id).unwrap().symbol, all.arrays.len());
        for i in 0..1000u32 {
            let bytes = i.to_le_bytes();
            all.replace(id, code(symbol, &bytes)).unwrap();
            assert_eq!(all.get(id).unwrap().bytes, bytes);
            assert!(all.arrays.len() <= 2 * size, "{} elements after {i}", all.arrays.len());
        }
        let after = say(&s, &all);
        assert!(after.iter().zip(&before).enumerate().all(|(i, (a, b))| (a == b) == (i != 4)));
        assert_eq!(all.replace(other, code(symbol, &[0; 4])), Err(ArtifactError::OtherSymbol));
        assert_eq!(all.replace(ArtifactId(9), code(symbol, &[0; 4])), Err(ArtifactError::NotHere));
        assert_eq!(all.replace(id, code(symbol, &[])), Err(ArtifactError::BadCode));
        assert_eq!(say(&s, &all), after);
    }
}
