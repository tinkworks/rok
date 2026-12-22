//! The ELF writer for Linux on x86-64 and arm64: a static executable, with no C library and no dynamic loader,
//! from the same artifacts as the Mach-O writer. Every part of the file is at the same offset in memory from the
//! image's start, which the system chooses. See docs/link.md.
#![deny(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

mod x86_64;

use std::ops::Range;
use std::time::Instant;

use super::aarch64::Failed;
use super::bytes::{put, round_up, slice_mut};
use super::stores::Stores;
use super::{LinkError, Options, Times, aarch64, macho};
use crate::artifact::{ArtifactId, ArtifactKind, Artifacts, Origin, SymbolId};
use crate::target::{Arch, Environment, Features, ObjectFormat, Os, Target, Version};

/// x86-64 Linux, with pages of 4 KiB. These belong in `crate::target` once a caller needs them there.
pub const X86_64_LINUX: Target = Target {
    arch: Arch::X86_64,
    os: Os::Linux,
    environment: Environment::Device,
    min_os: Version { major: 0, minor: 0, patch: 0 },
    sdk: Version { major: 0, minor: 0, patch: 0 },
    page_size: 0x1000,
    format: ObjectFormat::Elf,
    features: Features::BASELINE,
};

/// arm64 Linux, whose pages are 4, 16 or 64 KiB: segments are aligned to the largest, as GNU ld and lld do.
pub const AARCH64_LINUX: Target = Target { arch: Arch::Aarch64, page_size: 0x1_0000, ..X86_64_LINUX };

/// Every function and constant starts on a multiple of this, and its place is a multiple of it long.
const PLACE: u32 = 16;

const HEADER: u32 = 64;
const PROGRAM_HEADER: u32 = 56;
const SECTION_HEADER: u32 = 64;
const SYMBOL: u32 = 24;

/// A position-independent executable: the system loads it anywhere, as there is no address in it to fix.
const ET_DYN: u16 = 3;
const EM_X86_64: u16 = 62;
const EM_AARCH64: u16 = 183;

const PT_LOAD: u32 = 1;
const PT_NOTE: u32 = 4;
const PT_GNU_STACK: u32 = 0x6474_e551;
const EXECUTE: u32 = 1;
const WRITE: u32 = 2;
const READ: u32 = 4;

const SHT_PROGBITS: u32 = 1;
const SHT_SYMTAB: u32 = 2;
const SHT_STRTAB: u32 = 3;
const SHT_NOTE: u32 = 7;
const SHF_ALLOC: u64 = 2;
const SHF_EXECINSTR: u64 = 4;

/// The sections after the empty one, by their number: the note is 1.
const SECTIONS: [&str; 6] = [".note.gnu.build-id", ".text", ".rodata", ".symtab", ".strtab", ".shstrtab"];
const TEXT_SECTION: u16 = 2;
const CONST_SECTION: u16 = 3;
const STRTAB_SECTION: u32 = 5;
const SHSTRTAB_SECTION: u16 = 6;

/// Local symbols of a function and of data.
const FUNCTION: u8 = 2;
const OBJECT: u8 = 1;

/// The build ID's bytes, as long as GNU ld's default.
const BUILD_ID: u32 = 20;
const NT_GNU_BUILD_ID: u32 = 3;
/// The note's sizes and type, then its owner, then the ID.
const NOTE: u32 = 16 + BUILD_ID;
const NOTE_OWNER: &[u8; 4] = b"GNU\0";

/// Bytes the build ID hashes at a time, on the threads.
const CHUNK: usize = 1 << 16;

const LARGE: LinkError = LinkError::TooLarge;

/// x86-64's `int3`, which fills the room between functions and the spare room, so that code which runs off its end
/// stops: zeros there are `add [rax], al`. On arm64 zeros are `udf`, which traps.
const INT3: u8 = 0xcc;

fn check(target: &Target) -> Result<(), &'static str> {
    if target.format != ObjectFormat::Elf || target.os != Os::Linux || target.environment != Environment::Device {
        return Err("the ELF writer writes Linux executables");
    }
    match (target.arch, target.page_size) {
        (Arch::X86_64, 0x1000) | (Arch::Aarch64, 0x1_0000) => Ok(()),
        (Arch::X86_64, _) => Err("x86-64 Linux has pages of 4 KiB"),
        (Arch::Aarch64, _) => Err("arm64 Linux segments are aligned to 64 KiB, its largest page"),
    }
}

/// Hands out ranges of the file, one after another.
struct Cursor(u32);

impl Cursor {
    fn take(&mut self, size: u32, align: u32) -> Option<Range<u32>> {
        let start = round_up(self.0, align)?;
        self.0 = start.checked_add(size)?;
        Some(start..self.0)
    }
}

fn len(r: &Range<u32>) -> u32 {
    r.end.saturating_sub(r.start)
}

/// One artifact to link.
struct Part<'a> {
    id: ArtifactId,
    store: &'a Artifacts,
    /// Where its store's symbols start among all.
    symbols: usize,
    /// As `Stores` numbers it.
    symbol: u32,
    kind: ArtifactKind,
    align: u32,
    size: u32,
    place: Range<u32>,
}

impl Part<'_> {
    /// The same constant, made in another store or twice.
    fn equals(&self, other: &Self) -> bool {
        let data = self.kind == ArtifactKind::ReadOnlyData && other.kind == self.kind && self.align == other.align;
        data && self.store.bytes(self.id) == other.store.bytes(other.id)
    }
}

/// Bytes the artifact takes in the file: a multiple of `PLACE`. An empty constant that asks for a larger alignment
/// takes some too, as its address could else be past the end of the segment before it.
fn room(part: &Part<'_>) -> Option<u32> {
    if part.size == 0 && part.align > PLACE { Some(PLACE) } else { round_up(part.size, PLACE) }
}

/// The parts of the file, in order. The segments start at 0, `text.start` and `constants.start`.
#[derive(Default)]
struct Plan {
    program_headers: u32,
    note: Range<u32>,
    /// The first segment: the headers and the note.
    head: Range<u32>,
    /// The functions, then the room for growth.
    text: Range<u32>,
    code: Range<u32>,
    constants: Range<u32>,
    symtab: Range<u32>,
    strtab: Range<u32>,
    shstrtab: Range<u32>,
    section_headers: Range<u32>,
    entry: u32,
}

/// Every symbol's address and every artifact's place.
struct Placed<'a> {
    plan: Plan,
    stores: Stores<'a>,
    /// By the symbol's number in `stores`.
    addresses: Vec<Option<u32>>,
    /// The artifacts, in the order given, without repeated constants.
    parts: Vec<Part<'a>>,
    /// The symbols' names, as the string table holds them: only those of the parts, so nothing of other names
    /// or of the order they were interned in reaches the file.
    names: Vec<u8>,
}

impl<'a> Placed<'a> {
    fn new(stores: Stores<'a>, ids: &[ArtifactId]) -> Result<Self, LinkError> {
        let part = |id: &ArtifactId| {
            let (store, symbols) = stores.store(*id)?;
            let (symbol, kind, align, size) = store.outline(*id)?;
            let symbol = *stores.global().get(symbols.checked_add(symbol.index())?)?;
            Some(Part { id: *id, store, symbols, symbol, kind, align, size, place: 0..0 })
        };
        let parts = ids.iter().map(part).collect::<Option<_>>().ok_or(LinkError::NoArtifact)?;
        let addresses = vec![None; stores.len()];
        let mut placed = Self { plan: Plan::default(), stores, addresses, parts, names: Vec::new() };
        placed.share_constants()?;
        Ok(placed)
    }

    fn define(&mut self, symbol: u32, at: u32) -> Result<(), LinkError> {
        match self.addresses.get_mut(symbol as usize) {
            Some(address @ None) => *address = Some(at),
            _ => return Err(LinkError::Duplicate(self.stores.text(symbol))),
        }
        Ok(())
    }

    /// Leaves out every constant that an earlier one equals, so it is in the file once.
    fn share_constants(&mut self) -> Result<(), LinkError> {
        let mut first: Vec<Option<usize>> = vec![None; self.stores.len()];
        let mut repeated = Vec::new();
        for (i, part) in self.parts.iter().enumerate() {
            let Some(first) = first.get_mut(part.symbol as usize) else { continue };
            match first.and_then(|first| self.parts.get(first)) {
                None => *first = Some(i),
                Some(before) if part.equals(before) => repeated.push(i),
                Some(_) => return Err(LinkError::Duplicate(self.stores.text(part.symbol))),
            }
        }
        let mut repeated = repeated.into_iter().peekable();
        let mut i = 0usize;
        self.parts.retain(|_| {
            let keep = repeated.next_if_eq(&i).is_none();
            i = i.saturating_add(1);
            keep
        });
        Ok(())
    }

    /// Gives each artifact of one kind its place, one after another.
    fn add(&mut self, kind: ArtifactKind, cursor: &mut Cursor, page: u32) -> Result<(), LinkError> {
        let mut parts = std::mem::take(&mut self.parts);
        for part in parts.iter_mut().filter(|part| part.kind == kind) {
            if part.align > page {
                return Err(LinkError::Alignment(self.stores.text(part.symbol)));
            }
            if self.stores.origin(part.symbol) == Some(Origin::System) {
                return Err(LinkError::Duplicate(self.stores.text(part.symbol)));
            }
            part.place = room(part).and_then(|size| cursor.take(size, part.align.max(PLACE))).ok_or(LARGE)?;
            self.define(part.symbol, part.place.start)?;
        }
        self.parts = parts;
        Ok(())
    }

    fn place(&mut self, target: &Target, options: &Options<'_>) -> Result<(), LinkError> {
        let page = target.page_size;
        let data = self.parts.iter().any(|part| part.kind == ArtifactKind::ReadOnlyData && room(part) != Some(0));
        let p = &mut self.plan;
        p.program_headers = if data { 5 } else { 4 };
        let mut cursor = Cursor(HEADER);
        cursor.take(p.program_headers.checked_mul(PROGRAM_HEADER).ok_or(LARGE)?, 8).ok_or(LARGE)?;
        p.note = cursor.take(NOTE, 4).ok_or(LARGE)?;
        p.head = 0..cursor.0;

        let start = cursor.take(0, page).ok_or(LARGE)?.start;
        self.add(ArtifactKind::Code, &mut cursor, page)?;
        let entry = self.stores.number(options.entry);
        let at = entry.and_then(|entry| self.addresses.get(entry as usize)).copied().flatten();
        self.plan.entry = at.ok_or_else(|| LinkError::NoEntry(entry.map_or("?".to_string(), |entry| self.stores.text(entry))))?;
        self.plan.code = start..cursor.0;
        round_up(options.spare, PLACE).and_then(|size| cursor.take(size, PLACE)).ok_or(LARGE)?;
        self.plan.text = start..cursor.0;

        // Without data the last segment is left out, and constants that are empty stay after the code.
        let start = cursor.take(0, if data { page } else { PLACE }).ok_or(LARGE)?.start;
        self.add(ArtifactKind::ReadOnlyData, &mut cursor, page)?;
        self.plan.constants = start..cursor.0;

        self.names.push(0);
        for part in &self.parts {
            self.names.extend_from_slice(self.stores.name(part.symbol).ok_or(LARGE)?);
            self.names.push(0);
        }
        let symbols = u32::try_from(self.parts.len()).ok().and_then(|n| n.checked_add(1)).ok_or(LARGE)?;
        let p = &mut self.plan;
        p.symtab = symbols.checked_mul(SYMBOL).and_then(|size| cursor.take(size, 8)).ok_or(LARGE)?;
        p.strtab = u32::try_from(self.names.len()).ok().and_then(|size| cursor.take(size, 1)).ok_or(LARGE)?;
        p.shstrtab = u32::try_from(section_names().0.len()).ok().and_then(|size| cursor.take(size, 1)).ok_or(LARGE)?;
        let sections = u32::try_from(SECTIONS.len()).ok().and_then(|n| n.checked_add(1)).ok_or(LARGE)?;
        p.section_headers = sections.checked_mul(SECTION_HEADER).and_then(|size| cursor.take(size, 8)).ok_or(LARGE)?;
        Ok(())
    }
}

/// The section names' table, and where each name starts in it.
fn section_names() -> (Vec<u8>, [u32; 6]) {
    let mut text = vec![0];
    let mut at = [0; 6];
    for (name, at) in SECTIONS.iter().zip(&mut at) {
        *at = u32::try_from(text.len()).unwrap_or(0);
        text.extend_from_slice(name.as_bytes());
        text.push(0);
    }
    (text, at)
}

/// Little-endian fields, one after another.
#[derive(Default)]
struct Fields(Vec<u8>);

impl Fields {
    fn half(&mut self, n: u16) -> &mut Self {
        self.0.extend_from_slice(&n.to_le_bytes());
        self
    }

    fn word(&mut self, n: u32) -> &mut Self {
        self.0.extend_from_slice(&n.to_le_bytes());
        self
    }

    fn long(&mut self, n: u64) -> &mut Self {
        self.0.extend_from_slice(&n.to_le_bytes());
        self
    }

    fn bytes(&mut self, b: &[u8]) -> &mut Self {
        self.0.extend_from_slice(b);
        self
    }

    fn segment(&mut self, kind: u32, flags: u32, at: &Range<u32>, align: u32) -> &mut Self {
        let [start, size] = [at.start, len(at)].map(u64::from);
        self.word(kind).word(flags).long(start).long(start).long(start).long(size).long(size).long(align.into())
    }

    #[expect(clippy::too_many_arguments, reason = "the fields of a section header, in order")]
    fn section(&mut self, name: u32, kind: u32, flags: u64, at: &Range<u32>, link: u32, info: u32, align: u64, entry: u64) -> &mut Self {
        let loaded = flags & SHF_ALLOC != 0;
        let address = if loaded { u64::from(at.start) } else { 0 };
        self.word(name).word(kind).long(flags).long(address).long(at.start.into()).long(len(at).into());
        self.word(link).word(info).long(align).long(entry)
    }
}

/// The ELF header and the program headers.
fn headers(target: &Target, p: &Plan) -> Option<Vec<u8>> {
    let machine = if target.arch == Arch::X86_64 { EM_X86_64 } else { EM_AARCH64 };
    let mut f = Fields::default();
    // 64-bit, little-endian, version 1, System V.
    f.bytes(&[0x7f, b'E', b'L', b'F', 2, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    f.half(ET_DYN).half(machine).word(1).long(p.entry.into()).long(HEADER.into()).long(p.section_headers.start.into());
    let sections = u16::try_from(SECTIONS.len()).ok()?.checked_add(1)?;
    let program_headers = u16::try_from(p.program_headers).ok()?;
    f.word(0).half(64).half(56).half(program_headers).half(64).half(sections).half(SHSTRTAB_SECTION);
    f.segment(PT_LOAD, READ, &p.head, target.page_size);
    f.segment(PT_LOAD, READ | EXECUTE, &p.text, target.page_size);
    if p.program_headers == 5 {
        f.segment(PT_LOAD, READ, &p.constants, target.page_size);
    }
    f.segment(PT_NOTE, READ, &p.note, 4);
    f.segment(PT_GNU_STACK, READ | WRITE, &(0..0), 16);
    Some(f.0)
}

/// The symbols, their names and the section headers.
fn tables(out: &mut [u8], placed: &Placed<'_>) -> Option<()> {
    let p = &placed.plan;
    let mut symbols = Fields::default();
    symbols.bytes(&[0; SYMBOL as usize]);
    let mut name = 1u32;
    for part in &placed.parts {
        let (kind, section) = if part.kind == ArtifactKind::Code { (FUNCTION, TEXT_SECTION) } else { (OBJECT, CONST_SECTION) };
        symbols.word(name).bytes(&[kind, 0]).half(section).long(part.place.start.into()).long(part.size.into());
        let next = u32::try_from(placed.stores.name(part.symbol)?.len()).ok()?;
        name = name.checked_add(next)?.checked_add(1)?;
    }
    put(out, p.symtab.start, &symbols.0)?;
    put(out, p.strtab.start, &placed.names)?;
    let (section_names, at) = section_names();
    put(out, p.shstrtab.start, &section_names)?;

    let [note, text, constants, symtab, strtab, shstrtab] = at;
    let locals = u32::try_from(placed.parts.len()).ok()?.checked_add(1)?;
    let mut f = Fields::default();
    f.bytes(&[0; SECTION_HEADER as usize]);
    f.section(note, SHT_NOTE, SHF_ALLOC, &p.note, 0, 0, 4, 0);
    f.section(text, SHT_PROGBITS, SHF_ALLOC | SHF_EXECINSTR, &p.code, 0, 0, PLACE.into(), 0);
    f.section(constants, SHT_PROGBITS, SHF_ALLOC, &p.constants, 0, 0, PLACE.into(), 0);
    f.section(symtab, SHT_SYMTAB, 0, &p.symtab, STRTAB_SECTION, locals, 8, SYMBOL.into());
    f.section(strtab, SHT_STRTAB, 0, &p.strtab, 0, 0, 1, 0);
    f.section(shstrtab, SHT_STRTAB, 0, &p.shstrtab, 0, 0, 1, 0);
    put(out, p.section_headers.start, &f.0)?;

    let mut n = Fields::default();
    n.word(NOTE_OWNER.len().try_into().ok()?).word(BUILD_ID).word(NT_GNU_BUILD_ID).bytes(NOTE_OWNER);
    put(out, p.note.start, &n.0)
}

/// Links the artifacts in `ids`, in that order, out of one store or several, into a static executable for Linux,
/// and gives its bytes. They depend only on those artifacts, their order, their target and `options.spare`.
///
/// The system jumps to `options.entry` with the stack pointer at the argument count, then the arguments: it has
/// no caller to return to, and ends the program with a system call. There is no C library: a symbol of the
/// system's is not defined. `options.identifier` names a Mach-O signature, and an ELF file has none. `Times`'s
/// `signing` is the build ID's hashing, and `reading` is zero, as nothing reads the file back yet.
pub fn link(all: &[&Artifacts], ids: &[ArtifactId], options: &Options<'_>) -> Result<(Vec<u8>, Times), LinkError> {
    let mut times = Times::default();
    let mut clock = Instant::now();
    let mut lap = |to: &mut std::time::Duration| {
        *to = clock.elapsed();
        clock = Instant::now();
    };
    let stores = Stores::new(all)?;
    let target = stores.target()?;
    check(target).map_err(LinkError::Target)?;
    lap(&mut times.names);

    let mut placed = Placed::new(stores, ids)?;
    placed.place(target, options)?;
    lap(&mut times.layout);

    let p = &placed.plan;
    let mut out = vec![0; p.section_headers.end as usize];
    if target.arch == Arch::X86_64 {
        slice_mut(&mut out, p.text.start, len(&p.text)).ok_or(LARGE)?.fill(INT3);
    }
    put(&mut out, 0, &headers(target, p).ok_or(LARGE)?).ok_or(LARGE)?;
    for part in &placed.parts {
        put(&mut out, part.place.start, part.store.bytes(part.id)).ok_or(LARGE)?;
    }
    tables(&mut out, &placed).ok_or(LARGE)?;
    lap(&mut times.contents);

    // Each store's symbols in turn, so that a relocation looks in one place.
    let addresses = placed.stores.global().iter().map(|i| placed.addresses.get(*i as usize).copied().flatten());
    let addresses: Vec<Option<u32>> = addresses.collect();
    for Part { id, store, symbols, symbol, place, size, .. } in &placed.parts {
        // Its own bytes only, so that a relocation can't reach into the padding after them.
        let code = slice_mut(&mut out, place.start, *size).ok_or(LARGE)?;
        let own = addresses.get(*symbols..).unwrap_or(&[]);
        let address = |id: SymbolId| own.get(id.index()).copied().flatten();
        let relocs = store.relocs(*id);
        let data = p.constants.start;
        match target.arch {
            // A static executable imports nothing, so no symbol has a pointer.
            Arch::Aarch64 => aarch64::relocate(code, place.start, relocs, data, address, |_| None),
            Arch::X86_64 => x86_64::relocate(code, place.start, relocs, data, address),
        }
        .map_err(|e| match e {
            // `explain` takes a symbol of the system's for imported data, and here nothing is imported.
            Failed::Undefined(_, id) => LinkError::Undefined(store.text(id)),
            e => macho::explain(e, store, placed.stores.text(*symbol)),
        })?;
    }
    lap(&mut times.relocations);

    let id = build_id(&out, options.threads);
    put(&mut out, p.note.start.checked_add(16).ok_or(LARGE)?, &id).ok_or(LARGE)?;
    lap(&mut times.signing);
    Ok((out, times))
}

/// What names these bytes: BLAKE3 of each 64 KiB, on up to `threads` threads, then of those hashes. The number
/// of threads doesn't change it. Nothing checks it, so it needn't be SHA-256, which took 13 times as long on a
/// processor without SHA instructions (docs/link.md).
fn build_id(bytes: &[u8], threads: usize) -> [u8; BUILD_ID as usize] {
    const HASH: usize = 32;
    let chunks = bytes.len().div_ceil(CHUNK);
    let mut hashes = vec![0u8; chunks.saturating_mul(HASH)];
    let hash = |bytes: &[u8], hashes: &mut [u8]| {
        for (chunk, slot) in bytes.chunks(CHUNK).zip(hashes.as_chunks_mut::<HASH>().0) {
            *slot = *blake3::hash(chunk).as_bytes();
        }
    };
    let share = chunks.div_ceil(threads.max(1)).max(1);
    let mut shares = bytes.chunks(share.saturating_mul(CHUNK)).zip(hashes.chunks_mut(share.saturating_mul(HASH)));
    std::thread::scope(|scope| {
        let own = shares.next();
        for (bytes, hashes) in shares {
            scope.spawn(move || hash(bytes, hashes));
        }
        if let Some((bytes, hashes)) = own {
            hash(bytes, hashes);
        }
    });
    let mut id = [0; BUILD_ID as usize];
    id.iter_mut().zip(blake3::hash(&hashes).as_bytes()).for_each(|(to, from)| *to = *from);
    id
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_build_id_is_the_same_on_any_number_of_threads() {
        let bytes: Vec<u8> = (0..300_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
        let one = build_id(&bytes, 1);
        assert!((2..9).all(|threads| build_id(&bytes, threads) == one));
        assert_ne!(build_id(bytes.get(1..).unwrap(), 1), one);
        assert_eq!(build_id(&[], 4), build_id(&[], 1));
    }

    #[test]
    fn only_linux_targets_with_their_pages_are_written() {
        assert!(check(&X86_64_LINUX).is_ok() && check(&AARCH64_LINUX).is_ok());
        assert!(check(&Target::AARCH64_MACOS).is_err());
        assert!(check(&Target { page_size: 0x1000, ..AARCH64_LINUX }).is_err());
        assert!(check(&Target { page_size: 0x4000, ..X86_64_LINUX }).is_err());
    }

    #[test]
    fn the_section_names_are_where_the_headers_say() {
        let (text, at) = section_names();
        for (name, at) in SECTIONS.iter().zip(at) {
            let end = at as usize + name.len();
            assert_eq!(text.get(at as usize..=end), Some(&[name.as_bytes(), b"\0"].concat()[..]));
        }
    }
}
