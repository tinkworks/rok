//! The Mach-O writer for arm64 macOS, and the reader that finds in such a file what a patch changes.
//! Every part of the file is at the same offset in memory from the image's start, so one offset names both.
#![deny(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use std::borrow::Cow;
use std::ops::Range;
use std::time::Instant;

use super::aarch64::{self, Failed, INSTRUCTION, Refused, STUB};
use super::bytes::{array, le32, le64, put, round_up, slice, slice_mut, within};
use super::libraries::{Loaded, Used, Uses};
use super::stores::Stores;
use super::{LinkError, Malformed, Options, System, Times, sign};
use crate::artifact::{ArtifactId, ArtifactKind, Artifacts, LIB_SYSTEM, NameIndex, Origin, SymbolId, hash_name};
use crate::target::{Arch, Environment, ObjectFormat, Os, Target, Version};

/// Where the image is loaded, before the system slides it.
const BASE: u64 = 1 << 32;
/// Every function and constant starts on a multiple of this, and its place is a multiple of it long.
pub(super) const PLACE: u32 = 16;
const POINTER: u32 = 8;
const NLIST: u32 = 16;

const MAGIC: u32 = 0xfeed_facf;
const CPU_ARM64: u32 = 0x0100_000c;
/// No undefined symbols left, for the dynamic linker, two-level names, position-independent.
const HEADER_FLAGS: u32 = 0x20_0085;
const HEADER: u32 = 32;

const LC_SEGMENT_64: u32 = 0x19;
const LC_SYMTAB: u32 = 0x2;
const LC_DYSYMTAB: u32 = 0xb;
const LC_LOAD_DYLIB: u32 = 0xc;
const LC_LOAD_DYLINKER: u32 = 0xe;
const LC_LOAD_WEAK_DYLIB: u32 = 0x8000_0018;
const LC_UUID: u32 = 0x1b;
const LC_CODE_SIGNATURE: u32 = 0x1d;
const LC_BUILD_VERSION: u32 = 0x32;
const LC_MAIN: u32 = 0x8000_0028;
const LC_CHAINED_FIXUPS: u32 = 0x8000_0034;

const READ: u32 = 1;
const WRITE: u32 = 2;
const EXECUTE: u32 = 4;
/// The segment is made read-only once the system has bound its pointers.
const READ_ONLY_AFTER_BINDING: u32 = 0x10;

/// `__rok_link`, the table a patch reads: this header, then an entry for each defined symbol, in the
/// symbol table's order.
const TABLE_MAGIC: [u8; 8] = *b"rokLINK1";
/// The magic, how many entries, where the room for growth starts, where its free part starts, and its end.
const TABLE_HEADER: u32 = 24;
const FREE_AT: u32 = 16;
/// Four words: where the symbol's place starts and its size, and the same for the place it was moved to.
const ENTRY: u32 = 16;

/// Sections, numbered as the symbol table does.
const TEXT_SECTION: u8 = 1;
const CONST_SECTION: u8 = 3;
/// A symbol local to the file, defined in a section; and one another library defines.
const LOCAL: u8 = 0x0e;
const UNDEFINED: u8 = 0x01;
/// In an undefined symbol's description: it may be missing.
const WEAK: u16 = 0x40;

/// The parts of the file, in order. The segments start at 0, `got.start` and `fixups.start`.
#[derive(Clone, Debug, Default)]
struct Plan {
    /// Code, then the room for growth.
    text: Range<u32>,
    spare: u32,
    stubs: Range<u32>,
    constants: Range<u32>,
    table: Range<u32>,
    got: Range<u32>,
    fixups: Range<u32>,
    symtab: Range<u32>,
    indirect: Range<u32>,
    strtab: Range<u32>,
    signature: Range<u32>,
    entry: u32,
    defined: u32,
    imports: u32,
    /// The first of the imports, which have stubs. The others are data.
    functions: u32,
    page: u32,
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

struct Section<'a> {
    name: &'a str,
    at: &'a Range<u32>,
    align_log2: u32,
    flags: u32,
    /// For stubs and pointers: the first entry in the indirect symbol table, and a stub's size.
    reserved: [u32; 2],
}

struct Segment<'a> {
    name: &'a str,
    memory: Range<u64>,
    file: Range<u32>,
    protection: u32,
    flags: u32,
    sections: &'a [Section<'a>],
}

#[derive(Default)]
struct Commands {
    bytes: Vec<u8>,
    count: u32,
}

impl Commands {
    fn words(&mut self, words: &[u32]) {
        self.bytes.extend(words.iter().flat_map(|w| w.to_le_bytes()));
    }

    fn longs(&mut self, longs: &[u64]) {
        self.bytes.extend(longs.iter().flat_map(|w| w.to_le_bytes()));
    }

    /// A name in 16 bytes. All of them are ours, and shorter.
    fn name(&mut self, name: &str) {
        self.bytes.extend(name.bytes().chain(std::iter::repeat(0)).take(16));
    }

    /// One command: its number, its size once `body` has written the rest, padded to 8 bytes.
    fn command(&mut self, id: u32, body: impl FnOnce(&mut Self)) -> Option<()> {
        let start = u32::try_from(self.bytes.len()).ok()?;
        self.words(&[id, 0]);
        body(self);
        self.bytes.resize(self.bytes.len().next_multiple_of(8), 0);
        let size = u32::try_from(self.bytes.len()).ok()?.checked_sub(start)?;
        self.count = self.count.checked_add(1)?;
        put(&mut self.bytes, start.checked_add(4)?, &size.to_le_bytes())
    }

    fn segment(&mut self, s: &Segment<'_>) -> Option<()> {
        let count = u32::try_from(s.sections.len()).ok()?;
        self.command(LC_SEGMENT_64, |c| {
            c.name(s.name);
            let size = s.memory.end.saturating_sub(s.memory.start);
            c.longs(&[s.memory.start, size, u64::from(s.file.start), u64::from(len(&s.file))]);
            c.words(&[s.protection, s.protection, count, s.flags]);
            for section in s.sections {
                c.name(section.name);
                c.name(s.name);
                c.longs(&[address(section.at.start), u64::from(len(section.at))]);
                c.words(&[section.at.start, section.align_log2, 0, 0, section.flags]);
                c.words(&[section.reserved[0], section.reserved[1], 0]);
            }
        })
    }

    /// A command that names a range of the last segment.
    fn data(&mut self, id: u32, at: &Range<u32>) -> Option<()> {
        self.command(id, |c| c.words(&[at.start, len(at)]))
    }
}

fn address(at: u32) -> u64 {
    BASE.saturating_add(u64::from(at))
}

fn packed(v: Version) -> u32 {
    let [minor, patch] = [v.minor, v.patch].map(u32::from);
    (u32::from(v.major) << 16) | (minor << 8) | patch
}

/// The header and load commands. Their size depends on the libraries, not on the plan. The UUID is left zero, and
/// comes back as an offset.
fn header(target: &Target, p: &Plan, libraries: &[Loaded<'_>]) -> Option<(Vec<u8>, u32)> {
    let mut c = Commands::default();
    let mapped = |r: &Range<u32>| address(r.start)..address(r.end);
    let text = 0..p.got.start;
    let data = p.got.start..p.fixups.start;
    let link = p.fixups.start..p.signature.end;
    c.segment(&Segment { name: "__PAGEZERO", memory: 0..BASE, file: 0..0, protection: 0, flags: 0, sections: &[] })?;
    let section = |name, at, align_log2, flags, reserved| Section { name, at, align_log2, flags, reserved };
    c.segment(&Segment {
        name: "__TEXT",
        memory: mapped(&text),
        file: text,
        protection: READ | EXECUTE,
        flags: 0,
        // Only instructions, and for stubs, 12 bytes each from the start of the indirect table.
        sections: &[
            section("__text", &p.text, 4, 0x8000_0400, [0, 0]),
            section("__stubs", &p.stubs, 2, 0x8000_0408, [0, STUB]),
            section("__const", &p.constants, 4, 0, [0, 0]),
            section("__rok_link", &p.table, 2, 0, [0, 0]),
        ],
    })?;
    c.segment(&Segment {
        name: "__DATA_CONST",
        memory: mapped(&data),
        file: data,
        protection: READ | WRITE,
        flags: READ_ONLY_AFTER_BINDING,
        sections: &[section("__got", &p.got, 3, 6, [p.functions, 0])],
    })?;
    let end = round_up(link.end, p.page.max(1))?;
    c.segment(&Segment {
        name: "__LINKEDIT",
        memory: address(link.start)..address(end),
        file: link,
        protection: READ,
        flags: 0,
        sections: &[],
    })?;
    c.data(LC_CHAINED_FIXUPS, &p.fixups)?;
    let symbols = p.defined.checked_add(p.imports)?;
    c.command(LC_SYMTAB, |c| c.words(&[p.symtab.start, symbols, p.strtab.start, len(&p.strtab)]))?;
    let indirect = p.functions.checked_add(p.imports)?;
    c.command(LC_DYSYMTAB, |c| {
        c.words(&[0, p.defined, p.defined, 0, p.defined, p.imports, 0, 0, 0, 0, 0, 0, p.indirect.start, indirect, 0, 0, 0, 0]);
    })?;
    c.command(LC_LOAD_DYLINKER, |c| {
        c.words(&[12]);
        c.bytes.extend_from_slice(b"/usr/lib/dyld\0");
    })?;
    let uuid = u32::try_from(c.bytes.len()).ok()?.checked_add(HEADER)?.checked_add(8)?;
    c.command(LC_UUID, |c| c.longs(&[0, 0]))?;
    c.command(LC_BUILD_VERSION, |c| c.words(&[1, packed(target.min_os), packed(target.sdk), 0]))?;
    c.command(LC_MAIN, |c| c.longs(&[u64::from(p.entry), 0]))?;
    for library in libraries {
        c.command(if library.weak { LC_LOAD_WEAK_DYLIB } else { LC_LOAD_DYLIB }, |c| {
            // The name's offset, and a fixed timestamp.
            c.words(&[24, 2, packed(library.current), packed(library.compatibility)]);
            c.bytes.extend_from_slice(library.path.as_bytes());
            c.bytes.push(0);
        })?;
    }
    c.data(LC_CODE_SIGNATURE, &p.signature)?;

    let mut all = Commands::default();
    let size = u32::try_from(c.bytes.len()).ok()?;
    all.words(&[MAGIC, CPU_ARM64, 0, 2, c.count, size, HEADER_FLAGS, 0]);
    all.bytes.extend_from_slice(&c.bytes);
    Some((all.bytes, uuid))
}

/// The chained fixups: the names to bind, and where each page's chain of pointers starts. Zeros after the last name
/// make its size a multiple of 8, so that the symbols can start where it ends.
fn fixups(p: &Plan, imported: &[Used<'_>]) -> Option<Vec<u8>> {
    // Offsets of the parts: starts per image, starts of the one segment that has any, imports, names.
    const IMAGE: u32 = 32;
    const SEGMENT: u32 = 24;
    let pages = len(&p.got).div_ceil(p.page);
    let segment_size = pages.checked_mul(2)?.checked_add(22)?;
    let imports = round_up(IMAGE.checked_add(SEGMENT)?.checked_add(segment_size)?, 4)?;
    let names = p.imports.checked_mul(4)?.checked_add(imports)?;

    let mut c = Commands::default();
    // Version 0, imports of 4 bytes each, names not compressed.
    c.words(&[0, IMAGE, imports, names, p.imports, 1, 0, 0]);
    // Four segments; only the third has pointers.
    c.words(&[4, 0, 0, SEGMENT, 0, 0]);
    c.words(&[segment_size]);
    // Pointers hold offsets from the image's start (format 6).
    c.bytes.extend([u16::try_from(p.page).ok()?, 6].iter().flat_map(|h| h.to_le_bytes()));
    c.longs(&[u64::from(p.got.start)]);
    c.words(&[0]);
    c.bytes.extend_from_slice(&u16::try_from(pages).ok()?.to_le_bytes());
    // Each chain starts with its page, unless nothing is imported.
    let first: u16 = if p.imports == 0 { 0xffff } else { 0 };
    (0..pages).for_each(|_| c.bytes.extend_from_slice(&first.to_le_bytes()));
    c.bytes.resize(imports as usize, 0);

    let mut text = vec![0u8];
    for import in imported {
        let at = u32::try_from(text.len()).ok().filter(|at| *at < 1 << 23)?;
        c.words(&[u32::from(import.library) | (u32::from(import.weak) << 8) | (at << 9)]);
        text.extend_from_slice(import.name);
        text.push(0);
    }
    c.bytes.extend_from_slice(&text);
    c.bytes.resize(c.bytes.len().next_multiple_of(8), 0);
    Some(c.bytes)
}

fn check(target: &Target) -> Result<(), &'static str> {
    if target.format != ObjectFormat::MachO || target.os != Os::MacOs || target.environment != Environment::Device {
        return Err("only macOS executables are written yet");
    }
    if target.arch != Arch::Aarch64 {
        return Err("only aarch64 is written yet");
    }
    if target.page_size != 0x4000 {
        return Err("arm64 macOS has pages of 16 KiB");
    }
    Ok(())
}

const LARGE: LinkError = LinkError::TooLarge;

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

/// Every symbol's address and every artifact's place.
struct Placed<'a> {
    plan: Plan,
    stores: Stores<'a>,
    /// By the symbol's number in `stores`.
    addresses: Vec<Option<u32>>,
    /// The artifacts, in the order given.
    parts: Vec<Part<'a>>,
    /// What the system defines and the artifacts use: functions, then data, each in the order they first use it.
    uses: Uses<'a>,
    /// The names the file shows: the artifacts', then the imports'. No other name in the stores, and nothing of
    /// the order they were interned in, reaches the file, so a compiler that stays running and a new one
    /// write the same bytes.
    names: Vec<u8>,
}

impl<'a> Placed<'a> {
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
        if !repeated.is_empty() {
            let mut repeated = repeated.into_iter().peekable();
            let mut i = 0usize;
            self.parts.retain(|_| {
                let keep = repeated.next_if_eq(&i).is_none();
                i = i.saturating_add(1);
                keep
            });
        }
        self.plan.defined = u32::try_from(self.parts.len()).map_err(|_| LARGE)?;
        Ok(())
    }

    /// Gives each artifact of one kind its place, one after another.
    fn add(&mut self, kind: ArtifactKind, cursor: &mut Cursor) -> Result<(), LinkError> {
        let mut parts = std::mem::take(&mut self.parts);
        for part in parts.iter_mut().filter(|part| part.kind == kind) {
            if part.align > self.plan.page {
                return Err(LinkError::Alignment(self.stores.text(part.symbol)));
            }
            if self.stores.origin(part.symbol) == Some(Origin::System) {
                return Err(LinkError::Duplicate(self.stores.text(part.symbol)));
            }
            part.place = round_up(part.size, PLACE).and_then(|size| cursor.take(size, part.align.max(PLACE))).ok_or(LARGE)?;
            self.define(part.symbol, part.place.start)?;
        }
        self.parts = parts;
        Ok(())
    }

    /// Finds the imports in use, and their libraries.
    fn find_imports(&mut self, system: &'a System, target: &Target) -> Result<(), LinkError> {
        // Of each store's symbols: the system's, and not seen yet. One byte each, as every relocation looks here.
        let global = self.stores.global();
        let mut new: Vec<bool> = global.iter().map(|i| self.stores.origin(*i) == Some(Origin::System)).collect();
        let mut listed = vec![false; self.stores.len()];
        let mut found = Vec::new();
        for part in &self.parts {
            let new = new.get_mut(part.symbols..).unwrap_or(&mut []);
            for r in part.store.relocs(part.id) {
                let Some(new) = new.get_mut(r.target.index()).filter(|new| **new) else { continue };
                *new = false;
                let symbol = part.symbols.checked_add(r.target.index()).and_then(|i| global.get(i)).copied().ok_or(LARGE)?;
                // Another store may have used it before.
                if let Some(listed) = listed.get_mut(symbol as usize).filter(|listed| !**listed) {
                    *listed = true;
                    found.push((symbol, self.stores.name(symbol).ok_or(LARGE)?));
                }
            }
        }
        self.uses = Uses::new(&system.libraries, found, target.min_os)?;
        self.plan.functions = u32::try_from(self.uses.functions).map_err(|_| LARGE)?;
        self.plan.imports = u32::try_from(self.uses.imports.len()).map_err(|_| LARGE)?;
        Ok(())
    }

    /// Gives each imported function its stub. Data has only its pointer.
    fn stubs(&mut self, cursor: &mut Cursor) -> Result<(), LinkError> {
        let start = cursor.take(0, INSTRUCTION).ok_or(LARGE)?.start;
        for i in 0..self.uses.functions {
            let Some(symbol) = self.uses.imports.get(i).map(|import| import.symbol) else { continue };
            self.define(symbol, cursor.take(STUB, INSTRUCTION).ok_or(LARGE)?.start)?;
        }
        self.plan.stubs = start..cursor.0;
        Ok(())
    }

    /// Where the pointer is that the system fills in with the symbol's address.
    fn pointer(&self, symbol: u32) -> Option<u32> {
        self.uses.find(symbol)?.checked_mul(POINTER)?.checked_add(self.plan.got.start)
    }

    /// The parts after the constants.
    fn rest(&mut self, cursor: &mut Cursor, identifier: &str, blobs: &[Vec<u8>]) -> Option<()> {
        // The empty name first.
        self.names.push(0);
        for part in &self.parts {
            self.names.extend_from_slice(self.stores.name(part.symbol)?);
            self.names.push(0);
        }
        for import in &self.uses.imports {
            self.names.extend_from_slice(import.name);
            self.names.push(0);
        }
        let p = &mut self.plan;
        p.table = cursor.take(p.defined.checked_mul(ENTRY)?.checked_add(TABLE_HEADER)?, 4)?;
        p.got = cursor.take(p.imports.max(1).checked_mul(POINTER)?, p.page)?;
        p.fixups = cursor.take(0, p.page)?;
        p.fixups = cursor.take(u32::try_from(fixups(p, &self.uses.imports)?.len()).ok()?, p.page)?;
        // Apple's tools, `strip` first, take the file only if each of these starts where the one before ends, in this
        // order, and the signature on the next multiple of 16 (docs/link.md). So a part that needs no alignment of its
        // own must have a size that suits the next.
        p.symtab = cursor.take(p.defined.checked_add(p.imports)?.checked_mul(NLIST)?, 8)?;
        p.indirect = cursor.take(p.functions.checked_add(p.imports)?.checked_mul(4)?, 4)?;
        p.strtab = cursor.take(u32::try_from(self.names.len()).ok()?, 1)?;
        let signed = cursor.take(0, 16)?.start;
        p.signature = cursor.take(sign::size(signed, identifier, blobs)?, 1)?;
        Some(())
    }
}

fn place<'a>(
    stores: Stores<'a>,
    target: &Target,
    ids: &[ArtifactId],
    options: &Options<'_>,
    system: &'a System,
    blobs: &[Vec<u8>],
) -> Result<Placed<'a>, LinkError> {
    let plan = Plan { page: target.page_size, ..Plan::default() };
    let part = |id: &ArtifactId| {
        let (store, symbols) = stores.store(*id)?;
        let (symbol, kind, align, size) = store.outline(*id)?;
        let symbol = *stores.global().get(symbols.checked_add(symbol.index())?)?;
        Some(Part { id: *id, store, symbols, symbol, kind, align, size, place: 0..0 })
    };
    let parts = ids.iter().map(part).collect::<Option<_>>().ok_or(LinkError::NoArtifact)?;
    let addresses = vec![None; stores.len()];
    let mut all = Placed { plan, stores, addresses, parts, uses: Uses::default(), names: Vec::new() };
    all.share_constants()?;
    all.find_imports(system, target)?;

    let (head, _) = header(target, &all.plan, &all.uses.libraries).ok_or(LARGE)?;
    let mut cursor = Cursor(u32::try_from(head.len()).map_err(|_| LARGE)?);
    let start = cursor.take(0, PLACE).ok_or(LARGE)?.start;
    all.add(ArtifactKind::Code, &mut cursor)?;
    let entry = all.stores.number(options.entry);
    let at = entry.and_then(|entry| all.addresses.get(entry as usize)).copied().flatten();
    all.plan.entry = at.ok_or_else(|| LinkError::NoEntry(entry.map_or("?".to_string(), |entry| all.stores.text(entry))))?;
    let spare = round_up(options.spare, PLACE).and_then(|size| cursor.take(size, PLACE)).ok_or(LARGE)?;
    (all.plan.text, all.plan.spare) = (start..spare.end, spare.start);
    all.stubs(&mut cursor)?;

    let start = cursor.take(0, PLACE).ok_or(LARGE)?.start;
    all.add(ArtifactKind::ReadOnlyData, &mut cursor)?;
    all.plan.constants = start..cursor.0;
    let has_address = |symbol: u32| all.addresses.get(symbol as usize).is_some_and(Option::is_some);
    let placed = |symbol: &u32| has_address(*symbol) || all.uses.find(*symbol).is_some();
    if let Some([symbol, _]) = all.stores.both().iter().find(|both| both.iter().all(placed)) {
        return Err(LinkError::Duplicate(all.stores.text(*symbol)));
    }
    all.rest(&mut cursor, options.identifier, blobs).ok_or(LARGE)?;
    Ok(all)
}

pub(super) fn build(all: &[&Artifacts], ids: &[ArtifactId], options: &Options<'_>, system: &System) -> Result<(Vec<u8>, Times), LinkError> {
    let mut times = Times::default();
    let mut clock = Instant::now();
    let mut lap = |to: &mut std::time::Duration| {
        *to = clock.elapsed();
        clock = Instant::now();
    };
    let stores = Stores::new(all)?;
    let target = stores.target()?;
    check(target).map_err(LinkError::Target)?;
    if options.identifier.is_empty() || options.identifier.len() > 255 || options.identifier.contains('\0') {
        return Err(LinkError::BadIdentifier);
    }
    lap(&mut times.names);

    let blobs = sign::blobs(&system.entitlements).ok_or(LARGE)?;
    let placed = place(stores, target, ids, options, system, &blobs)?;
    lap(&mut times.layout);

    let p = &placed.plan;
    let mut out = vec![0; p.signature.end as usize];
    let (head, uuid) = header(target, p, &placed.uses.libraries).ok_or(LARGE)?;
    put(&mut out, 0, &head).ok_or(LARGE)?;
    for part in &placed.parts {
        put(&mut out, part.place.start, part.store.bytes(part.id)).ok_or(LARGE)?;
    }
    tables(&mut out, &placed).ok_or(LARGE)?;
    lap(&mut times.contents);

    // Each store's symbols in turn, so that a relocation looks in one place.
    let addresses = placed.stores.global().iter().map(|i| placed.addresses.get(*i as usize).copied().flatten());
    let addresses: Vec<Option<u32>> = addresses.collect();
    for Part { id, store, symbols, symbol, place, .. } in &placed.parts {
        let code = slice_mut(&mut out, place.start, len(place)).ok_or(LARGE)?;
        let own = addresses.get(*symbols..).unwrap_or(&[]);
        let address = |id: SymbolId| own.get(id.index()).copied().flatten();
        let pointer = |id: SymbolId| placed.pointer(*placed.stores.global().get(symbols.checked_add(id.index())?)?);
        aarch64::relocate(code, place.start, store.relocs(*id), p.constants.start, address, pointer)
            .map_err(|e| explain(e, store, placed.stores.text(*symbol)))?;
    }
    lap(&mut times.relocations);

    let says = sign::Says { identifier: options.identifier, text: p.got.start, blobs: &blobs, threads: options.threads };
    sign::write(&mut out, p.signature.start, uuid, &says).ok_or(LARGE)?;
    lap(&mut times.signing);
    Ok((out, times))
}

/// `of` is the artifact's name, and `store` its store.
pub(super) fn explain(e: Failed, store: &Artifacts, of: String) -> LinkError {
    match e {
        // Every import in use has a pointer, and a stub unless it is data.
        Failed::NoPointer(offset, _) => LinkError::Relocation { of, offset, why: "only an import has a pointer" },
        Failed::Undefined(offset, id) if store.origin(id) == Some(Origin::System) => {
            LinkError::Relocation { of, offset, why: "imported data is reached only through its pointer" }
        }
        Failed::Undefined(_, id) => LinkError::Undefined(store.text(id)),
        Failed::At(offset, Refused::Far(why) | Refused::Wrong(why)) => LinkError::Relocation { of, offset, why },
    }
}

/// Everything between the code and the signature: stubs and their pointers, `__rok_link`, the fixups and
/// the symbols.
fn tables(out: &mut [u8], placed: &Placed<'_>) -> Option<()> {
    let (p, stores) = (&placed.plan, &placed.stores);
    let mut stubs = Vec::with_capacity(len(&p.stubs) as usize);
    let mut pointers = Vec::with_capacity(len(&p.got) as usize);
    let per_page = p.page / POINTER;
    for i in 0..p.functions {
        let pointer = i.checked_mul(POINTER)?.checked_add(p.got.start)?;
        for word in aarch64::stub(p.stubs.start.checked_add(i.checked_mul(STUB)?)?, pointer).ok()? {
            stubs.extend_from_slice(&word.to_le_bytes());
        }
    }
    for i in 0..p.imports {
        // The import's number, how many 4-byte steps to the page's next pointer, and that it is a bind.
        let last = i.checked_add(1)? == p.imports || i.checked_rem(per_page)? == per_page.checked_sub(1)?;
        let next: u64 = if last { 0 } else { 2 };
        pointers.extend_from_slice(&(u64::from(i) | (next << 51) | (1 << 63)).to_le_bytes());
    }
    put(out, p.stubs.start, &stubs)?;
    put(out, p.got.start, &pointers)?;

    let mut table = Vec::with_capacity(len(&p.table) as usize);
    table.extend_from_slice(&TABLE_MAGIC);
    table.extend([p.defined, p.spare, p.spare, p.text.end].iter().flat_map(|w| w.to_le_bytes()));
    let mut nlist = Vec::with_capacity(len(&p.symtab) as usize);
    let mut symbol = |name: u32, kind: u8, section: u8, description: u16, value: u64| {
        nlist.extend_from_slice(&name.to_le_bytes());
        nlist.extend_from_slice(&[kind, section]);
        nlist.extend_from_slice(&description.to_le_bytes());
        nlist.extend_from_slice(&value.to_le_bytes());
    };
    // Where the next symbol's name is among the names, which are in the same order.
    let mut name = 1u32;
    let mut next = |text: &[u8]| {
        let at = name;
        name = at.checked_add(u32::try_from(text.len()).ok()?)?.checked_add(1)?;
        Some(at)
    };
    for Part { symbol: id, kind, place, .. } in &placed.parts {
        for word in [place.start, len(place), 0, 0] {
            table.extend_from_slice(&word.to_le_bytes());
        }
        let section = if *kind == ArtifactKind::Code { TEXT_SECTION } else { CONST_SECTION };
        symbol(next(stores.name(*id)?)?, LOCAL, section, 0, address(place.start));
    }
    for import in &placed.uses.imports {
        let description = (u16::from(import.library) << 8) | if import.weak { WEAK } else { 0 };
        symbol(next(import.name)?, UNDEFINED, 0, description, 0);
    }
    put(out, p.table.start, &table)?;
    put(out, p.symtab.start, &nlist)?;
    put(out, p.fixups.start, &fixups(p, &placed.uses.imports)?)?;
    // The stubs' symbols, then the pointers'.
    let numbers = (0..p.functions).chain(0..p.imports).filter_map(|i| i.checked_add(p.defined));
    put(out, p.indirect.start, &numbers.flat_map(u32::to_le_bytes).collect::<Vec<u8>>())?;
    put(out, p.strtab.start, &placed.names)
}

/// Where a defined symbol lives: the place it was linked at, which every reference uses, and the place in the
/// room for growth it was given later, empty until then.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Entry {
    pub(super) home: Range<u32>,
    pub(super) moved: Range<u32>,
}

/// Where the parts are that a patch reads or changes.
#[derive(Clone, Debug)]
pub(super) struct Map {
    pub(super) text: Range<u32>,
    stubs: Range<u32>,
    constants: Range<u32>,
    /// The pointers to the imports.
    got: u32,
    table: u32,
    defined: u32,
    imports: u32,
    /// The first of the imports, which have stubs.
    functions: u32,
    /// The room for growth, and where its free part starts.
    spare: Range<u32>,
    pub(super) free: u32,
    symtab: u32,
    strtab: Range<u32>,
    /// The libraries' paths, in the order of their numbers.
    libraries: Vec<Range<u32>>,
    pub(super) signature: sign::Layout,
}

const SHORT: Malformed = Malformed("a load command is cut short");
const RANGE: Malformed = Malformed("a part lies outside the file");

/// The symbol table's kind, section and description of a function.
const FUNCTION: u32 = u32::from_le_bytes([LOCAL, TEXT_SECTION, 0, 0]);

/// What the load commands name.
#[derive(Default)]
struct Found {
    text: Option<Range<u32>>,
    stubs: Option<Range<u32>>,
    constants: Option<Range<u32>>,
    table: Option<Range<u32>>,
    got: Option<Range<u32>>,
    symtab: Option<[u32; 4]>,
    uuid: Option<u32>,
    version: Option<[u32; 4]>,
    signature: Option<[u32; 2]>,
    libraries: Vec<Range<u32>>,
}

fn words<const N: usize>(b: &[u8], at: u32) -> Option<[u32; N]> {
    let mut out = [0; N];
    for (i, w) in (0u32..).zip(&mut out) {
        *w = le32(b, i.checked_mul(4)?.checked_add(at)?)?;
    }
    Some(out)
}

/// Where the path is in the file that a command at `at` to load a library names.
fn path(command: &[u8], at: u32) -> Option<Range<u32>> {
    let start = le32(command, 8)?;
    let size = command.get(start as usize..)?.iter().position(|b| *b == 0)?;
    let start = at.checked_add(start)?;
    Some(start..start.checked_add(u32::try_from(size).ok()?)?)
}

impl Found {
    fn read(b: &[u8]) -> Result<Self, Malformed> {
        let [magic, cpu, _, kind, count, size, ..]: [u32; 8] = words(b, 0).ok_or(Malformed("it is too short"))?;
        if (magic, cpu, kind) != (MAGIC, CPU_ARM64, 2) {
            return Err(Malformed("it is not an arm64 Mach-O executable"));
        }
        let mut found = Self::default();
        let end = HEADER.checked_add(size).filter(|e| *e as usize <= b.len()).ok_or(SHORT)?;
        let mut at = HEADER;
        for _ in 0..count {
            let [id, size] = words(b, at).ok_or(SHORT)?;
            let next = at.checked_add(size).filter(|n| size >= 8 && *n <= end).ok_or(SHORT)?;
            let body = slice(b, at, size).ok_or(SHORT)?;
            match id {
                LC_SEGMENT_64 => found.sections(body).ok_or(SHORT)?,
                LC_SYMTAB => found.symtab = Some(words(body, 8).ok_or(SHORT)?),
                LC_UUID if size == 24 => found.uuid = at.checked_add(8),
                LC_BUILD_VERSION => found.version = Some(words(body, 8).ok_or(SHORT)?),
                LC_LOAD_DYLIB | LC_LOAD_WEAK_DYLIB => found.libraries.push(path(body, at).ok_or(SHORT)?),
                LC_CODE_SIGNATURE => found.signature = Some(words(body, 8).ok_or(SHORT)?),
                _ => {}
            }
            at = next;
        }
        Ok(found)
    }

    fn sections(&mut self, segment: &[u8]) -> Option<()> {
        for i in 0..le32(segment, 64)? {
            let at = i.checked_mul(80)?.checked_add(72)?;
            let name: [u8; 16] = array(segment, at)?;
            let start = le32(segment, at.checked_add(48)?)?;
            let size = u32::try_from(le64(segment, at.checked_add(40)?)?).ok()?;
            let range = Some(start..start.checked_add(size)?);
            match name.split(|b| *b == 0).next()? {
                b"__text" => self.text = range,
                b"__stubs" => self.stubs = range,
                b"__const" => self.constants = range,
                b"__rok_link" => self.table = range,
                b"__got" => self.got = range,
                _ => {}
            }
        }
        Some(())
    }
}

impl Map {
    pub(super) fn read(target: &Target, b: &[u8]) -> Result<Self, Malformed> {
        check(target).map_err(Malformed)?;
        let f = Found::read(b)?;
        if f.version != Some([1, packed(target.min_os), packed(target.sdk), 0]) {
            return Err(Malformed("it is for another target"));
        }
        let missing = Malformed("a section or load command is missing");
        let (text, stubs) = (f.text.ok_or(missing)?, f.stubs.ok_or(missing)?);
        let (constants, table) = (f.constants.ok_or(missing)?, f.table.ok_or(missing)?);
        let got = f.got.ok_or(missing)?;
        let [symtab, symbols, strtab, strtab_size] = f.symtab.ok_or(missing)?;
        let [signed, signature_size] = f.signature.ok_or(missing)?;
        if signed.checked_add(signature_size).is_none_or(|end| end as usize != b.len()) {
            return Err(Malformed("the signature doesn't end the file"));
        }
        let signature = sign::read(b, signed, f.uuid.ok_or(missing)?)?;

        let all = 0..signed;
        let strtab = strtab..strtab.checked_add(strtab_size).ok_or(RANGE)?;
        let nlists = symbols.checked_mul(NLIST).and_then(|n| symtab.checked_add(n)).ok_or(RANGE)?;
        if ![&text, &stubs, &constants, &table, &got, &strtab, &(symtab..nlists)].iter().all(|r| within(r, &all)) {
            return Err(RANGE);
        }

        let odd = Malformed("`__rok_link` is not one this version of rok writes");
        if array(b, table.start) != Some(TABLE_MAGIC) {
            return Err(odd);
        }
        let [defined, spare, free, spare_end] = words(b, table.start.checked_add(8).ok_or(odd)?).ok_or(odd)?;
        let imports = symbols.checked_sub(defined).ok_or(odd)?;
        let size = defined.checked_mul(ENTRY).and_then(|n| n.checked_add(TABLE_HEADER)).ok_or(odd)?;
        let spare = spare..spare_end;
        let functions = len(&stubs) / STUB;
        let stubs_fit = functions <= imports && functions.checked_mul(STUB) == Some(len(&stubs));
        let sizes = len(&table) == size && stubs_fit && imports.max(1).checked_mul(POINTER) == Some(len(&got));
        if !sizes || !within(&spare, &text) || spare.end != text.end || !within(&(free..free), &spare) {
            return Err(odd);
        }
        let (table, got) = (table.start, got.start);
        let libraries = f.libraries;
        let map =
            Self { text, stubs, constants, got, table, defined, imports, functions, spare, free, symtab, strtab, libraries, signature };
        map.check_entries(b).ok_or(Malformed("`__rok_link` and the symbols don't agree"))?;
        Ok(map)
    }

    /// Every defined symbol is at one of its two places, those are in its section, and no two places overlap.
    fn check_entries(&self, b: &[u8]) -> Option<()> {
        let mut rooms = Vec::new();
        let (mut code, mut data) = (self.text.start, self.constants.start);
        for i in 0..self.defined {
            let e = self.entry(b, i)?;
            let [_, kind, value, high] = words(b, self.nlist(i)?)?;
            let is_code = kind == FUNCTION;
            let is_data = kind == u32::from_le_bytes([LOCAL, CONST_SECTION, 0, 0]);
            let (from, limit) = if is_code { (&mut code, self.spare.start) } else { (&mut data, self.constants.end) };
            let moved = e.moved == (0..0) || is_code && !e.moved.is_empty() && within(&e.moved, &(self.spare.start..self.free));
            let value = (u64::from(high) << 32) | u64::from(value);
            let here = value == address(e.home.start) || !e.moved.is_empty() && value == address(e.moved.start);
            let ends = e.home.start | e.home.end | e.moved.start | e.moved.end;
            let home = within(&e.home, &(*from..limit)) && !(is_code && e.home.is_empty());
            if !((is_code || is_data) && moved && here && home && ends.is_multiple_of(PLACE)) {
                return None;
            }
            *from = e.home.end;
            if !e.moved.is_empty() {
                rooms.push(e.moved);
            }
        }
        rooms.sort_unstable_by_key(|r| r.start);
        rooms.windows(2).all(|two| matches!(two, [a, b] if a.end <= b.start)).then_some(())
    }

    pub(super) fn entry_at(&self, i: u32) -> Option<u32> {
        self.table.checked_add(TABLE_HEADER)?.checked_add(i.checked_mul(ENTRY)?)
    }

    pub(super) fn entry(&self, b: &[u8], i: u32) -> Option<Entry> {
        let [home, size, moved, moved_size] = words(b, self.entry_at(i)?)?;
        Some(Entry { home: home..home.checked_add(size)?, moved: moved..moved.checked_add(moved_size)? })
    }

    pub(super) fn is_code(&self, b: &[u8], i: u32) -> Option<bool> {
        Some(le32(b, self.nlist(i)?.checked_add(4)?)? == FUNCTION)
    }

    /// Where the constants start: every function and stub is before.
    pub(super) fn data(&self) -> u32 {
        self.constants.start
    }

    /// Where the table says how much of the room for growth is used.
    pub(super) fn free_at(&self) -> Option<u32> {
        self.table.checked_add(FREE_AT)
    }

    pub(super) fn spare_left(&self) -> u32 {
        self.spare.end.saturating_sub(self.free)
    }

    fn nlist(&self, i: u32) -> Option<u32> {
        self.symtab.checked_add(i.checked_mul(NLIST)?)
    }

    /// Where the symbol table holds the address of symbol `i`, and what it holds for `at`.
    pub(super) fn value(&self, i: u32, at: u32) -> Option<(u32, [u8; 8])> {
        Some((self.nlist(i)?.checked_add(8)?, address(at).to_le_bytes()))
    }

    /// The address every reference to symbol `i` uses: a home, or an import's stub. Imported data has none.
    pub(super) fn address(&self, b: &[u8], i: u32) -> Option<u32> {
        match i.checked_sub(self.defined) {
            None => Some(self.entry(b, i)?.home.start),
            Some(import) if import < self.functions => self.stubs.start.checked_add(import.checked_mul(STUB)?),
            Some(_) => None,
        }
    }

    /// Where the pointer to symbol `i` is, if that is an import.
    pub(super) fn pointer(&self, i: u32) -> Option<u32> {
        i.checked_sub(self.defined)?.checked_mul(POINTER)?.checked_add(self.got)
    }

    pub(super) fn origin(&self, i: u32) -> Origin {
        if i < self.defined { Origin::Rok } else { Origin::System }
    }

    fn name<'b>(&self, b: &'b [u8], i: u32) -> Option<&'b [u8]> {
        let start = self.strtab.start.checked_add(le32(b, self.nlist(i)?)?)?;
        let rest = b.get(start as usize..self.strtab.end as usize)?;
        rest.get(..rest.iter().position(|c| *c == 0)?)
    }

    /// The name of symbol `i` as a store holds it: with its library, if that isn't libSystem.
    pub(super) fn key<'b>(&self, b: &'b [u8], i: u32) -> Option<Cow<'b, [u8]>> {
        let name = self.name(b, i)?;
        if i < self.defined {
            return Some(name.into());
        }
        // From 1, in the symbol's last byte before its address.
        let [.., number] = array::<4>(b, self.nlist(i)?.checked_add(4)?)?;
        let at = self.libraries.get(usize::from(number).checked_sub(1)?)?;
        let library = slice(b, at.start, len(at))?;
        Some(if library == LIB_SYSTEM.as_bytes() { name.into() } else { [name, &[0], library].concat().into() })
    }

    pub(super) fn names(&self, b: &[u8]) -> Result<NameIndex, Malformed> {
        let mut index = NameIndex::default();
        for i in 0..self.defined.saturating_add(self.imports) {
            let name = self.key(b, i).ok_or(Malformed("a symbol's name or library is outside its table"))?;
            let hash = hash_name(&name);
            // Also what keeps this linear, whatever the file says.
            if index.find(hash, |other| self.key(b, other).as_ref() == Some(&name)).is_some() {
                return Err(Malformed("two symbols have one name"));
            }
            index.insert(hash, i);
        }
        Ok(index)
    }
}
