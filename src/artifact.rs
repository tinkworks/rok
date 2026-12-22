//! What a back end returns for one definition, instance and target (docs/design.md, choices 5 to 10), and
//! what a writer such as `link` puts in a file. Everything lives in a few flat arrays shared by all
//! artifacts; an artifact is a row of ranges into them. See docs/link.md.

use std::collections::HashMap;
use std::fmt;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::atomic::{AtomicU32, Ordering};

use crate::query::StableHasher;
use crate::target::{Arch, Target};

/// A symbol of one `Artifacts`. It names its store, and any other store refuses it. Like `DefId`, it means
/// nothing outside this process: a stored artifact has to write names (#13).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SymbolId {
    store: u32,
    index: u32,
}

impl SymbolId {
    pub(crate) fn store(self) -> u32 {
        self.store
    }

    pub(crate) fn index(self) -> usize {
        self.index as usize
    }
}

/// The library that `Origin::System` alone means on macOS.
pub(crate) const LIB_SYSTEM: &str = "/usr/lib/libSystem.B.dylib";

/// Where a symbol's definition comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// An artifact.
    Rok,
    /// A function or data of a system library: the C library, libSystem on macOS, unless `Artifacts::import` names
    /// another.
    System,
}

#[derive(Clone, Copy, Debug)]
struct Symbol {
    hash: u64,
    name: u32,
    len: u32,
    origin: Origin,
}

/// A store's names, in one array. An import from another library than libSystem has the library's path after its
/// name, with a NUL between: the same name in two libraries is two symbols. `split` takes them apart.
#[derive(Debug, Default)]
pub(crate) struct Symbols {
    text: Vec<u8>,
    rows: Vec<Symbol>,
    index: NameIndex,
}

impl Symbols {
    fn intern(&mut self, name: &str, origin: Origin) -> Result<u32, ArtifactError> {
        if name.is_empty() || name.contains('\0') {
            return Err(ArtifactError::BadName);
        }
        self.add(name, origin)
    }

    fn add(&mut self, name: &str, origin: Origin) -> Result<u32, ArtifactError> {
        let hash = hash_name(name.as_bytes());
        if let Some(i) = self.index.find(hash, |i| self.name(i) == Some(name.as_bytes())) {
            return if self.origin(i) == Some(origin) { Ok(i) } else { Err(ArtifactError::TwoOrigins) };
        }
        let id = fit(self.rows.len())?;
        let row = Symbol { hash, name: fit(self.text.len())?, len: fit(name.len())?, origin };
        fit(self.text.len().saturating_add(name.len()))?;
        self.text.extend_from_slice(name.as_bytes());
        self.rows.push(row);
        self.index.insert(hash, id);
        Ok(id)
    }

    pub(crate) fn len(&self) -> usize {
        self.rows.len()
    }

    pub(crate) fn name(&self, i: u32) -> Option<&[u8]> {
        let s = self.rows.get(i as usize)?;
        self.text.get(s.name as usize..(s.name as usize).checked_add(s.len as usize)?)
    }

    pub(crate) fn origin(&self, i: u32) -> Option<Origin> {
        self.rows.get(i as usize).map(|s| s.origin)
    }

    /// Every symbol's hash of its name, and its origin.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (u64, Origin)> + '_ {
        self.rows.iter().map(|s| (s.hash, s.origin))
    }
}

/// `Symbols`' name of a symbol, for an error.
pub(crate) fn readable(symbol: &[u8]) -> String {
    let (name, library) = split(symbol);
    let name = String::from_utf8_lossy(name).into_owned();
    library.map_or(name.clone(), |library| format!("{name} from {}", String::from_utf8_lossy(library)))
}

/// A symbol's name in the file, and the path of the library it is from, if `Symbols` holds one.
pub(crate) fn split(symbol: &[u8]) -> (&[u8], Option<&[u8]>) {
    let mut parts = symbol.splitn(2, |b| *b == 0);
    (parts.next().unwrap_or(symbol), parts.next())
}

pub(crate) fn hash_name(name: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    name.hash(&mut h);
    h.finish()
}

/// An open-addressing table of indices into names kept elsewhere, so a name is stored once.
#[derive(Clone, Debug, Default)]
pub(crate) struct NameIndex {
    /// Part of a name's hash, and its index or `FREE`. The length is a power of two, or zero.
    slots: Vec<(u32, u32)>,
    used: usize,
}

/// No index: a table of so many names wouldn't fit in memory.
const FREE: u32 = u32::MAX;

impl NameIndex {
    /// With room for `names` names.
    pub(crate) fn with_room(names: usize) -> Self {
        Self { slots: vec![(0, FREE); names.saturating_mul(2).next_power_of_two().max(64)], used: 0 }
    }

    /// The part of a hash that is kept.
    fn short(hash: u64) -> u32 {
        u32::try_from(hash >> 32).unwrap_or(0)
    }

    /// The slots to try, in order.
    fn probe(&self, short: u32) -> impl Iterator<Item = usize> + use<> {
        let len = self.slots.len();
        (0..len).map(move |i| (short as usize).wrapping_add(i) & len.wrapping_sub(1))
    }

    /// The name with this hash that `is` accepts. Two names may share a hash, so `is` has to compare them.
    pub(crate) fn find(&self, hash: u64, is: impl Fn(u32) -> bool) -> Option<u32> {
        let short = Self::short(hash);
        for slot in self.probe(short) {
            match self.slots.get(slot) {
                Some((_, FREE)) | None => return None,
                Some((s, i)) if *s == short && is(*i) => return Some(*i),
                Some(_) => {}
            }
        }
        None
    }

    pub(crate) fn insert(&mut self, hash: u64, index: u32) {
        if self.used >= self.slots.len() / 2 {
            let bigger = vec![(0, FREE); self.slots.len().saturating_mul(2).max(64)];
            for (short, i) in std::mem::replace(&mut self.slots, bigger) {
                if i != FREE {
                    self.place(short, i);
                }
            }
        }
        self.place(Self::short(hash), index);
        self.used = self.used.saturating_add(1);
    }

    fn place(&mut self, short: u32, index: u32) {
        let free = self.probe(short).find(|&s| self.slots.get(s).is_some_and(|(_, i)| *i == FREE));
        if let Some(slot) = free.and_then(|s| self.slots.get_mut(s)) {
            *slot = (short, index);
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
/// whose address field the writer fills in. On x86-64 it is a 32-bit field inside an instruction, at `offset`.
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
    /// A call or tail call: `bl` or `b` on aarch64. On x86-64 the 32-bit displacement of `call`, `jmp` or a
    /// conditional `jmp`, which counts from the field's end, as the instruction ends there: the linker writes the
    /// target minus the field's address minus 4 (ELF's `R_X86_64_PLT32` with an addend of -4).
    Call,
    /// x86-64 only: a 32-bit field that holds the target plus `addend` minus the field's own address (ELF's
    /// `R_X86_64_PC32`). In the displacement of `[rip + disp32]`, `addend` is -4 when the field ends the
    /// instruction, and less by the bytes of an immediate after it. The target must be data.
    PcRel32,
    /// The 4 KiB page of an address: `adrp`.
    Page,
    /// The rest of the address: `add`, or a load or store with an unsigned offset, scaled by its size.
    PageOffset,
    /// The 4 KiB page of an import's pointer, which the system fills in with the symbol's address: `adrp`. It is how
    /// code reaches imported data, and learns whether a weak import is there: the pointer is 0 if not.
    PointerPage,
    /// The rest of the pointer's address: `ldr` of 8 bytes, which loads the symbol's address.
    PointerPageOffset,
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

/// One artifact: what a back end hands to `Artifacts::push`, and what `Artifacts::get` gives back. Its symbols
/// are the store's own.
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
    /// Every function has a frame, the runtime's and those that call nothing included. `None` for data.
    pub prologue: Option<Prologue>,
    /// In order. Empty for data, and for a function that never returns.
    pub epilogues: &'a [Epilogue],
    /// How far the function moves the stack pointer: the frame record, the saved registers and the locals, a
    /// multiple of 16. 0 for data.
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

/// An artifact's row in one `Artifacts`, which it names, as `SymbolId` does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ArtifactId {
    store: u32,
    row: u32,
}

impl ArtifactId {
    pub(crate) fn store(self) -> u32 {
        self.store
    }
}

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

/// A store: artifacts for one target in flat arrays, and the names they use. Each back-end thread fills its own,
/// and `link` takes them all. It can't be cloned: two stores with one number could each give an id a meaning.
#[derive(Debug)]
pub struct Artifacts {
    /// This store's number, unique in the process, which its ids hold. It reaches no output.
    number: u32,
    target: Target,
    symbols: Symbols,
    /// What `constant` made.
    constants: HashMap<SymbolId, ArtifactId>,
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

impl Prologue {
    /// Whether a function of `len` bytes can have this frame: the record and the saved registers fit in it, and the
    /// prologue is long enough to store them.
    fn fits(self, len: u32, frame_size: u32, arch: Arch) -> bool {
        let pairs = self.saved.count_ones();
        let least = pairs.saturating_mul(16).saturating_add(16);
        let ordered = self.frame_at <= self.end && self.end <= len && self.frame_at > 0;
        let arch = match arch {
            // `stp` and `mov` or `add` for the record, and an `stp` for each pair there is.
            Arch::Aarch64 => {
                let whole = [self.frame_at, self.end, len].iter().all(|n| n.is_multiple_of(4));
                whole && self.saved & !0x0f1f == 0 && self.frame_at >= 8 && self.end >= pairs.saturating_mul(4).saturating_add(8)
            }
            Arch::X86_64 => true,
        };
        ordered && arch && frame_size >= least && frame_size.is_multiple_of(16)
    }
}

impl Artifact<'_> {
    fn check(&self, store: u32, arch: Arch) -> Result<(), ArtifactError> {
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
        let theirs = self.relocs.iter().map(|r| r.target).chain(self.source_map.iter().map(|m| m.of)).chain([self.symbol]);
        if theirs.into_iter().any(|id| id.store != store) {
            return Err(ArtifactError::NotHere);
        }
        // Each epilogue starts after the prologue, or the epilogue before it, has ended.
        let mut before = match (self.kind, self.prologue) {
            (ArtifactKind::Code, Some(p)) if p.fits(len, self.frame_size, arch) => p.end,
            (ArtifactKind::ReadOnlyData, None) if self.epilogues.is_empty() && self.frame_size == 0 => 0,
            _ => return Err(ArtifactError::BadFrame),
        };
        let step = if arch == Arch::Aarch64 { 4 } else { 1 };
        for e in self.epilogues {
            let whole = e.start.is_multiple_of(step) && e.end.is_multiple_of(step);
            if e.start < before || e.end <= e.start || e.end > len || !whole {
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
        static NEXT: AtomicU32 = AtomicU32::new(0);
        Self {
            number: NEXT.fetch_add(1, Ordering::Relaxed),
            target,
            symbols: Symbols::default(),
            constants: HashMap::new(),
            rows: Vec::new(),
            arrays: Arrays::default(),
            dead: 0,
        }
    }

    /// The id of `name`, new or not. A name is what the file's symbol table shows, so on macOS a C function
    /// starts with `_`. It has one origin. In every store of a build it means the same definition and instance, and
    /// from build to build too: a patch finds the old code by it.
    pub fn intern(&mut self, name: &str, origin: Origin) -> Result<SymbolId, ArtifactError> {
        Ok(SymbolId { store: self.number, index: self.symbols.intern(name, origin)? })
    }

    /// The id of what the library at `library`, its install name, calls `name`. An import is this pair: the same name in
    /// another library is another symbol. From libSystem it is what `intern` gives for `Origin::System`.
    pub fn import(&mut self, library: &str, name: &str) -> Result<SymbolId, ArtifactError> {
        if library == LIB_SYSTEM {
            return self.intern(name, Origin::System);
        }
        if [library, name].iter().any(|s| s.is_empty() || s.contains('\0')) {
            return Err(ArtifactError::BadName);
        }
        let index = self.symbols.add(&format!("{name}\0{library}"), Origin::System)?;
        Ok(SymbolId { store: self.number, index })
    }

    /// Adds constant bytes, such as a string's, and gives their symbol. It is named by their content and
    /// alignment, so equal constants are one, in this store and in the file. Link the id too, wherever it was
    /// made: `link` keeps the first of equal constants.
    pub fn constant(&mut self, bytes: &[u8], align: u32) -> Result<(SymbolId, ArtifactId), ArtifactError> {
        let hash = StableHasher::new("constant").write_u64(align.into()).write_bytes(bytes).finish().to_string();
        let symbol = self.intern(&format!("rok.const.{}", hash.get(..32).unwrap_or(&hash)), Origin::Rok)?;
        if let Some(id) = self.constants.get(&symbol) {
            return Ok((symbol, *id));
        }
        let id = self.push(Artifact {
            symbol,
            kind: ArtifactKind::ReadOnlyData,
            align,
            bytes,
            relocs: &[],
            bindings: &[],
            source_map: &[],
            prologue: None,
            epilogues: &[],
            frame_size: 0,
            calls_indirectly: false,
        })?;
        self.constants.insert(symbol, id);
        Ok((symbol, id))
    }

    /// A symbol's name, or `"?"` for an id of another store. An import's is without its library.
    pub fn name(&self, id: SymbolId) -> &str {
        self.key(id).map(|key| split(key).0).and_then(|b| std::str::from_utf8(b).ok()).unwrap_or("?")
    }

    /// The name as `Symbols` holds it.
    pub(crate) fn key(&self, id: SymbolId) -> Option<&[u8]> {
        if id.store == self.number { self.symbols.name(id.index) } else { None }
    }

    /// The name for an error, with an import's library.
    pub(crate) fn text(&self, id: SymbolId) -> String {
        readable(self.key(id).unwrap_or(b"?"))
    }

    pub(crate) fn origin(&self, id: SymbolId) -> Option<Origin> {
        if id.store == self.number { self.symbols.origin(id.index) } else { None }
    }

    pub(crate) fn number(&self) -> u32 {
        self.number
    }

    pub(crate) fn symbols(&self) -> &Symbols {
        &self.symbols
    }

    pub fn target(&self) -> &Target {
        &self.target
    }

    /// Copies one artifact in, so a back end can reuse its buffers for the next. A refused one is not added.
    pub fn push(&mut self, a: Artifact<'_>) -> Result<ArtifactId, ArtifactError> {
        a.check(self.number, self.target.arch)?;
        let row_number = fit(self.rows.len())?;
        let row = self.arrays.add(&a)?;
        self.rows.push(row);
        Ok(ArtifactId { store: self.number, row: row_number })
    }

    fn row(&self, id: ArtifactId) -> Option<&Row> {
        self.rows.get(id.row as usize).filter(|_| id.store == self.number)
    }

    /// Puts a new artifact of the same symbol in the place of `id`, which stays valid, so after an edit only
    /// what changed is compiled and pushed. The old one's space is taken back once half of all is unused.
    ///
    /// A row that `constant` made can't be replaced, as its name says what is in it: make a new constant instead.
    ///
    /// Another store's artifact doesn't fit here: list its id instead of the old one, and nothing is replaced.
    pub fn replace(&mut self, id: ArtifactId, a: Artifact<'_>) -> Result<(), ArtifactError> {
        a.check(self.number, self.target.arch)?;
        let old = self.get(id).ok_or(ArtifactError::NotHere)?;
        if old.symbol != a.symbol {
            return Err(ArtifactError::OtherSymbol);
        }
        if self.constants.get(&a.symbol) == Some(&id) {
            return Err(ArtifactError::NamedByContent);
        }
        let dead = old.elements();
        let new = self.arrays.add(&a)?;
        if let Some(row) = self.rows.get_mut(id.row as usize) {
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

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn get(&self, id: ArtifactId) -> Option<Artifact<'_>> {
        self.row(id).map(|row| self.arrays.view(row))
    }

    /// What layout needs of an artifact: its symbol, kind, alignment and size.
    pub(crate) fn outline(&self, id: ArtifactId) -> Option<(SymbolId, ArtifactKind, u32, u32)> {
        self.row(id).map(|row| (row.symbol, row.kind, row.align, row.bytes.len))
    }

    pub(crate) fn relocs(&self, id: ArtifactId) -> &[Reloc] {
        self.row(id).map_or(&[], |row| row.relocs.of(&self.arrays.relocs))
    }

    pub(crate) fn bytes(&self, id: ArtifactId) -> &[u8] {
        self.row(id).map_or(&[], |row| row.bytes.of(&self.arrays.bytes))
    }

    /// In the order they were pushed.
    pub fn iter(&self) -> impl Iterator<Item = Artifact<'_>> {
        self.rows.iter().map(|row| self.arrays.view(row))
    }

    /// All ids, in the order they were pushed.
    pub fn ids(&self) -> impl Iterator<Item = ArtifactId> + use<> {
        let store = self.number;
        (0..u32::try_from(self.rows.len()).unwrap_or(u32::MAX)).map(move |row| ArtifactId { store, row })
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
    /// A replacement is for a row that `constant` made.
    NamedByContent,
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
            Self::BadFrame => "a function without a possible frame, or data with one",
            Self::NotHere => "an id is not from this store",
            Self::OtherSymbol => "a replacement has another symbol",
            Self::NamedByContent => "a constant is named by its content, so it can't be replaced",
            Self::TooLarge => "more than 4 GiB of artifacts or names",
        })
    }
}

impl std::error::Error for ArtifactError {}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Prologue = Prologue { frame_at: 8, end: 8, saved: 0 };

    /// The smallest function there can be: only the record.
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
            prologue: Some(NONE),
            frame_size: 16,
            calls_indirectly: false,
        }
    }

    fn store() -> Artifacts {
        Artifacts::new(Target::AARCH64_MACOS)
    }

    #[test]
    fn a_name_has_one_id_and_one_origin() {
        let mut s = store();
        let ids: Vec<_> = (0..500).map(|i| s.intern(&format!("f{i}"), Origin::Rok).unwrap()).collect();
        for (i, &id) in ids.iter().enumerate() {
            assert_eq!(s.intern(&format!("f{i}"), Origin::Rok), Ok(id));
            assert_eq!(s.name(id), format!("f{i}"));
        }
        assert_eq!(s.symbols.len(), 500);
        assert_eq!(s.intern("f7", Origin::System), Err(ArtifactError::TwoOrigins));
        assert_eq!(s.intern("", Origin::Rok), Err(ArtifactError::BadName));
        assert_eq!(s.intern("a\0b", Origin::Rok), Err(ArtifactError::BadName));
    }

    #[test]
    fn an_import_is_a_library_and_a_name() {
        let mut s = store();
        let a = s.import("/a", "_f").unwrap();
        let [again, b, system] = ["/a", "/b", LIB_SYSTEM].map(|library| s.import(library, "_f").unwrap());
        assert_eq!(a, again);
        assert!(a != b && b != system && a != system);
        assert_eq!(s.intern("_f", Origin::System), Ok(system));
        assert_eq!([a, b, system].map(|id| s.name(id)), ["_f"; 3]);
        assert_eq!([a, system].map(|id| s.text(id)), ["_f from /a", "_f"]);
        for (library, name) in [("", "_f"), ("/a", ""), ("/a\0b", "_f"), ("/a", "_f\0/b")] {
            assert_eq!(s.import(library, name), Err(ArtifactError::BadName));
        }
    }

    #[test]
    fn two_names_with_one_hash_are_two_names() {
        let mut index = NameIndex::default();
        for i in 0..100 {
            index.insert(7, i);
        }
        assert_eq!((index.find(7, |i| i == 63), index.find(7, |_| false), index.find(8 << 32, |_| true)), (Some(63), None, None));
    }

    #[test]
    fn artifacts_come_back_as_pushed_and_a_refused_one_leaves_nothing() {
        let mut all = store();
        let (f, g) = (all.intern("f", Origin::Rok).unwrap(), all.intern("g", Origin::Rok).unwrap());
        let relocs = [f, g, g].map(|target| Reloc { offset: 4, kind: RelocKind::Call, target, addend: 0 });
        let marks = [SourceMark { code: 0, source: 3, of: f }, SourceMark { code: 4, source: 9, of: g }];
        let epilogues = [Epilogue { start: 16, end: 20 }];
        let prologue = Prologue { frame_at: 12, end: 12, saved: 1 };
        let first = all.push(code(g, &[1; 8])).unwrap();
        let full = Artifact {
            relocs: &relocs,
            source_map: &marks,
            prologue: Some(prologue),
            epilogues: &epilogues,
            frame_size: 32,
            calls_indirectly: true,
            ..code(f, &[2; 20])
        };
        let second = all.push(full).unwrap();

        let frame = |prologue, frame_size| (Artifact { prologue: Some(prologue), frame_size, ..full }, ArtifactError::BadFrame);
        let ways_out = |epilogues| (Artifact { epilogues, ..full }, ArtifactError::BadFrame);
        let data = Artifact { kind: ArtifactKind::ReadOnlyData, prologue: None, epilogues: &[], frame_size: 0, ..full };
        let refused = [
            (Artifact { align: 3, ..full }, ArtifactError::BadAlign),
            (Artifact { bytes: &[], relocs: &[], ..full }, ArtifactError::BadCode),
            (Artifact { bindings: &[Binding { parameter: 0, slot: 0, writable: true }], ..full }, ArtifactError::BadCode),
            (Artifact { bytes: &[2; 4], ..full }, ArtifactError::BadReloc),
            (Artifact { source_map: &[marks[1], marks[0]], ..full }, ArtifactError::BadSourceMap),
            // A function has a frame, it holds what it says it does, and it is set up by whole instructions.
            (Artifact { prologue: None, ..full }, ArtifactError::BadFrame),
            (Artifact { prologue: None, epilogues: &[], frame_size: 0, ..full }, ArtifactError::BadFrame),
            frame(prologue, 0),
            frame(prologue, 16),
            frame(prologue, 33),
            frame(prologue, 40),
            frame(Prologue { saved: 3, ..prologue }, 48),
            frame(Prologue { saved: 0x20, ..prologue }, 32),
            frame(Prologue { frame_at: 4, ..prologue }, 32),
            frame(Prologue { frame_at: 10, ..prologue }, 32),
            frame(Prologue { frame_at: 16, ..prologue }, 32),
            frame(Prologue { end: 24, ..prologue }, 32),
            (Artifact { bytes: &[2; 21], ..full }, ArtifactError::BadFrame),
            ways_out(&[Epilogue { start: 8, end: 20 }]),
            ways_out(&[Epilogue { start: 16, end: 24 }]),
            ways_out(&[Epilogue { start: 17, end: 20 }]),
            ways_out(&[Epilogue { start: 16, end: 16 }]),
            ways_out(&[Epilogue { start: 16, end: 20 }; 2]),
            // Data has none.
            (Artifact { prologue: Some(prologue), ..data }, ArtifactError::BadFrame),
            (Artifact { frame_size: 32, ..data }, ArtifactError::BadFrame),
            (Artifact { epilogues: &epilogues, ..data }, ArtifactError::BadFrame),
        ];
        for (a, why) in refused {
            assert_eq!(all.push(a), Err(why), "{a:?}");
        }

        assert_eq!((all.len(), all.iter().count()), (2, 2));
        assert_eq!(all.get(first).unwrap().bytes, [1; 8]);
        let a = all.get(second).unwrap();
        assert_eq!((a.bytes, a.relocs, a.source_map, a.prologue), (&[2; 20][..], &relocs[..], &marks[..], Some(prologue)));
        assert_eq!(a.calls().collect::<Vec<_>>(), [f, g, g]);
        assert!(a.calls_itself() && a.calls_indirectly && a.frame_size == 32);
        assert!(!all.get(first).unwrap().calls_itself());
        // The largest frame there is: every pair, and locals.
        let most = Prologue { frame_at: 44, end: 52, saved: 0x0f1f };
        assert!(all.push(Artifact { prologue: Some(most), frame_size: 176, ..code(g, &[1; 52]) }).is_ok());
    }

    #[test]
    fn an_id_of_another_store_is_refused_everywhere() {
        let (mut a, mut b) = (store(), store());
        // The same number and, in the second, another name.
        let (ours, theirs) = (a.intern("f", Origin::Rok).unwrap(), b.intern("g", Origin::Rok).unwrap());
        let (id, other) = (a.push(code(ours, &[1; 8])).unwrap(), b.push(code(theirs, &[2; 8])).unwrap());
        let relocs = [Reloc { offset: 0, kind: RelocKind::Call, target: theirs, addend: 0 }];
        let marks = [SourceMark { code: 0, source: 0, of: theirs }];
        for bad in [
            code(theirs, &[1; 8]),
            Artifact { relocs: &relocs, ..code(ours, &[1; 8]) },
            Artifact { source_map: &marks, ..code(ours, &[1; 8]) },
        ] {
            assert_eq!(a.push(bad), Err(ArtifactError::NotHere));
            assert_eq!(a.replace(id, bad), Err(ArtifactError::NotHere));
        }
        assert_eq!(a.replace(other, code(ours, &[1; 8])), Err(ArtifactError::NotHere));
        assert!(a.get(other).is_none() && a.name(theirs) == "?" && a.len() == 1);
    }

    #[test]
    fn a_constant_is_named_by_its_bytes_and_alignment() {
        let (mut a, mut b) = (store(), store());
        let (hello, id) = a.constant(b"hello", 1).unwrap();
        assert_eq!(a.constant(b"hello", 1), Ok((hello, id)));
        let (empty, _) = a.constant(b"", 1).unwrap();
        let (wide, _) = a.constant(b"hello", 8).unwrap();
        assert_eq!(a.len(), 3);
        let (same, _) = b.constant(b"hello", 1).unwrap();
        assert_eq!(a.name(hello), b.name(same));
        assert!(a.name(hello) != a.name(wide) && a.name(hello) != a.name(empty));
        // Pinned: a patch finds a constant of an earlier build by it.
        assert_eq!(a.name(hello), "rok.const.70c33d0e7cf7b84d71fe4046347160ca");
        // So another content can't take its place.
        let other = Artifact { bytes: b"other", ..a.get(id).unwrap() };
        let mut store = Artifacts::new(Target::AARCH64_MACOS);
        let (symbol, id) = store.constant(b"hello", 1).unwrap();
        assert_eq!(store.replace(id, Artifact { symbol, ..other }), Err(ArtifactError::NamedByContent));
        assert_eq!((store.constant(b"hello", 1), store.get(id).unwrap().bytes), (Ok((symbol, id)), &b"hello"[..]));
    }

    #[test]
    fn a_replaced_artifact_keeps_its_id_and_the_old_ones_space_is_taken_back() {
        let mut all = store();
        let symbols: Vec<_> = (0..10).map(|i| all.intern(&format!("f{i}"), Origin::Rok).unwrap()).collect();
        let ids: Vec<_> = (0..9u8)
            .map(|i| {
                let target = symbols[usize::from(i) + 1];
                let relocs = [Reloc { offset: 0, kind: RelocKind::Call, target, addend: 0 }];
                let source_map = [SourceMark { code: 0, source: 1, of: target }];
                all.push(Artifact { relocs: &relocs, source_map: &source_map, ..code(symbols[usize::from(i)], &[i; 8]) }).unwrap()
            })
            .collect();
        let say = |all: &Artifacts| all.iter().map(|a| format!("{a:?}")).collect::<Vec<_>>();
        let (before, size) = (say(&all), all.arrays.len());
        for i in 0..1000u64 {
            all.replace(ids[4], code(symbols[4], &i.to_le_bytes())).unwrap();
            assert_eq!(all.get(ids[4]).unwrap().bytes, i.to_le_bytes());
            assert!(all.arrays.len() <= 2 * size, "{} elements after {i}", all.arrays.len());
        }
        let after = say(&all);
        assert!(after.iter().zip(&before).enumerate().all(|(i, (a, b))| (a == b) == (i != 4)));
        assert_eq!(all.replace(ids[5], code(symbols[4], &[0; 8])), Err(ArtifactError::OtherSymbol));
        assert_eq!(all.replace(ArtifactId { row: 9, ..ids[0] }, code(symbols[4], &[0; 8])), Err(ArtifactError::NotHere));
        assert_eq!(all.replace(ids[4], code(symbols[4], &[])), Err(ArtifactError::BadCode));
        assert_eq!(say(&all), after);
    }
}
