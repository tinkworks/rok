//! The Mach-O writer for arm64 macOS, and the reader that finds in such a file what a patch changes.
//! Every part of the file is at the same offset in memory from the image's start, so one offset names both.
#![deny(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use std::ops::Range;
use std::time::Instant;

use super::aarch64::{self, Failed, INSTRUCTION, STUB};
use super::bytes::{array, le32, le64, put, round_up, slice, slice_mut, within};
use super::{LinkError, Malformed, Options, Times, sign};
use crate::artifact::{ArtifactKind, Artifacts, NameIndex, Origin, SymbolId, Symbols, hash_name};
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

/// The header and load commands. Their size doesn't depend on the plan. The UUID is left zero, and comes
/// back as an offset.
fn header(target: &Target, p: &Plan) -> Option<(Vec<u8>, u32)> {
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
        sections: &[section("__got", &p.got, 3, 6, [p.imports, 0])],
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
    let indirect = p.imports.checked_mul(2)?;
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
    c.command(LC_LOAD_DYLIB, |c| {
        // The name's offset, a fixed timestamp, and any version of the library.
        c.words(&[24, 2, 0x1_0000, 0x1_0000]);
        c.bytes.extend_from_slice(b"/usr/lib/libSystem.B.dylib\0");
    })?;
    c.data(LC_CODE_SIGNATURE, &p.signature)?;

    let mut all = Commands::default();
    let size = u32::try_from(c.bytes.len()).ok()?;
    all.words(&[MAGIC, CPU_ARM64, 0, 2, c.count, size, HEADER_FLAGS, 0]);
    all.bytes.extend_from_slice(&c.bytes);
    Some((all.bytes, uuid))
}

/// The chained fixups: the names to bind, and where each page's chain of pointers starts.
fn fixups(p: &Plan, symbols: &Symbols) -> Option<Vec<u8>> {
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
    for id in symbols.imports() {
        let at = u32::try_from(text.len()).ok().filter(|at| *at < 1 << 23)?;
        // From the first library, not weak.
        c.words(&[1 | (at << 9)]);
        text.extend_from_slice(symbols.name(id).as_bytes());
        text.push(0);
    }
    c.bytes.extend_from_slice(&text);
    Some(c.bytes)
}

fn check(target: &Target) -> Result<(), &'static str> {
    if target.format != ObjectFormat::MachO || target.os != Os::MacOs || target.environment != Environment::Device {
        return Err("only macOS executables are written yet");
    }
    if target.arch != Arch::Aarch64 {
        return Err("only aarch64 is written yet");
    }
    if !target.page_size.is_power_of_two() || !(sign::PAGE..=0x8000).contains(&target.page_size) {
        return Err("the page size must be a power of two from 4 to 32 KiB");
    }
    Ok(())
}

const LARGE: LinkError = LinkError::TooLarge;

/// Every symbol's address and every artifact's place.
struct Placed<'a> {
    plan: Plan,
    symbols: &'a Symbols,
    /// By `SymbolId`.
    addresses: Vec<Option<u32>>,
    /// By artifact, in order.
    places: Vec<Range<u32>>,
}

impl Placed<'_> {
    fn define(&mut self, id: SymbolId, at: u32) -> Result<(), LinkError> {
        let address = self.addresses.get_mut(id.index()).ok_or_else(|| LinkError::Undefined(self.symbols.name(id).to_string()))?;
        match address.replace(at) {
            None => Ok(()),
            Some(_) => Err(LinkError::Duplicate(self.symbols.name(id).to_string())),
        }
    }

    /// Gives each artifact of one kind its place, one after another.
    fn add(&mut self, kind: ArtifactKind, artifacts: &Artifacts, cursor: &mut Cursor) -> Result<(), LinkError> {
        for (i, (symbol, k, align, bytes)) in artifacts.sizes().enumerate() {
            if k != kind {
                continue;
            }
            if align > self.plan.page {
                return Err(LinkError::Alignment(self.symbols.name(symbol).to_string()));
            }
            let place = round_up(len(&bytes), PLACE).and_then(|size| cursor.take(size, align.max(PLACE))).ok_or(LARGE)?;
            self.define(symbol, place.start)?;
            if let Some(p) = self.places.get_mut(i) {
                *p = place;
            }
        }
        Ok(())
    }
}

fn place<'a>(target: &Target, symbols: &'a Symbols, artifacts: &Artifacts, options: &Options<'_>) -> Result<Placed<'a>, LinkError> {
    let plan = Plan {
        page: target.page_size,
        defined: u32::try_from(artifacts.len()).map_err(|_| LARGE)?,
        imports: u32::try_from(symbols.imports().count()).map_err(|_| LARGE)?,
        ..Plan::default()
    };
    let (head, _) = header(target, &plan).ok_or(LARGE)?;
    let mut cursor = Cursor(u32::try_from(head.len()).map_err(|_| LARGE)?);
    let mut all = Placed { plan, symbols, addresses: vec![None; symbols.len()], places: vec![0..0; artifacts.len()] };

    let start = cursor.take(0, PLACE).ok_or(LARGE)?.start;
    all.add(ArtifactKind::Code, artifacts, &mut cursor)?;
    let entry = all.addresses.get(options.entry.index()).copied().flatten();
    all.plan.entry = entry.ok_or_else(|| LinkError::NoEntry(symbols.name(options.entry).to_string()))?;
    let spare = round_up(options.spare, PLACE).and_then(|size| cursor.take(size, PLACE)).ok_or(LARGE)?;
    (all.plan.text, all.plan.spare) = (start..spare.end, spare.start);

    all.plan.stubs = all.plan.imports.checked_mul(STUB).and_then(|size| cursor.take(size, INSTRUCTION)).ok_or(LARGE)?;
    let mut stub = all.plan.stubs.start;
    for id in symbols.imports() {
        all.define(id, stub)?;
        stub = stub.checked_add(STUB).ok_or(LARGE)?;
    }

    let start = cursor.take(0, PLACE).ok_or(LARGE)?.start;
    all.add(ArtifactKind::ReadOnlyData, artifacts, &mut cursor)?;
    all.plan.constants = start..cursor.0;
    rest(&mut all.plan, &mut cursor, symbols, options.identifier).ok_or(LARGE)?;
    Ok(all)
}

/// The parts after the constants.
fn rest(p: &mut Plan, cursor: &mut Cursor, symbols: &Symbols, identifier: &str) -> Option<()> {
    p.table = cursor.take(p.defined.checked_mul(ENTRY)?.checked_add(TABLE_HEADER)?, 4)?;
    p.got = cursor.take(p.imports.max(1).checked_mul(POINTER)?, p.page)?;
    p.fixups = cursor.take(0, p.page)?;
    p.fixups = cursor.take(u32::try_from(fixups(p, symbols)?.len()).ok()?, p.page)?;
    p.symtab = cursor.take(p.defined.checked_add(p.imports)?.checked_mul(NLIST)?, 8)?;
    p.indirect = cursor.take(p.imports.checked_mul(8)?, 4)?;
    p.strtab = cursor.take(u32::try_from(symbols.text().len()).ok()?, 1)?;
    let signed = cursor.take(0, 16)?.start;
    p.signature = cursor.take(sign::size(signed, identifier)?, 1)?;
    Some(())
}

pub(super) fn build(
    target: &Target,
    symbols: &Symbols,
    artifacts: &Artifacts,
    options: &Options<'_>,
) -> Result<(Vec<u8>, Times), LinkError> {
    check(target).map_err(LinkError::Target)?;
    if options.identifier.is_empty() || options.identifier.len() > 255 || options.identifier.contains('\0') {
        return Err(LinkError::BadIdentifier);
    }
    let mut times = Times::default();
    let mut clock = Instant::now();
    let mut lap = |to: &mut std::time::Duration| {
        *to = clock.elapsed();
        clock = Instant::now();
    };

    let placed = place(target, symbols, artifacts, options)?;
    lap(&mut times.layout);

    let p = &placed.plan;
    let mut out = vec![0; p.signature.end as usize];
    let (head, uuid) = header(target, p).ok_or(LARGE)?;
    put(&mut out, 0, &head).ok_or(LARGE)?;
    for (a, place) in artifacts.iter().zip(&placed.places) {
        put(&mut out, place.start, a.bytes).ok_or(LARGE)?;
    }
    tables(&mut out, &placed, artifacts).ok_or(LARGE)?;
    lap(&mut times.contents);

    for (a, place) in artifacts.iter().zip(&placed.places) {
        let code = slice_mut(&mut out, place.start, len(place)).ok_or(LARGE)?;
        aarch64::relocate(code, place.start, a.relocs, |id| placed.addresses.get(id.index()).copied().flatten())
            .map_err(|e| explain(e, symbols, a.symbol))?;
    }
    lap(&mut times.relocations);

    sign::write(&mut out, p.signature.start, uuid, options.identifier, p.got.start, options.threads).ok_or(LARGE)?;
    lap(&mut times.signing);
    Ok((out, times))
}

pub(super) fn explain(e: Failed, symbols: &Symbols, of: SymbolId) -> LinkError {
    match e {
        Failed::Undefined(id) => LinkError::Undefined(symbols.name(id).to_string()),
        Failed::At(offset, why) => LinkError::Relocation { of: symbols.name(of).to_string(), offset, why },
    }
}

/// Everything between the code and the signature: stubs and their pointers, `__rok_link`, the fixups and
/// the symbols.
fn tables(out: &mut [u8], placed: &Placed<'_>, artifacts: &Artifacts) -> Option<()> {
    let (p, symbols) = (&placed.plan, placed.symbols);
    let mut stubs = Vec::with_capacity(len(&p.stubs) as usize);
    let mut pointers = Vec::with_capacity(len(&p.got) as usize);
    let per_page = p.page / POINTER;
    for i in 0..p.imports {
        let pointer = i.checked_mul(POINTER)?.checked_add(p.got.start)?;
        for word in aarch64::stub(p.stubs.start.checked_add(i.checked_mul(STUB)?)?, pointer).ok()? {
            stubs.extend_from_slice(&word.to_le_bytes());
        }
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
    for ((id, kind, ..), place) in artifacts.sizes().zip(&placed.places) {
        for word in [place.start, len(place), 0, 0] {
            table.extend_from_slice(&word.to_le_bytes());
        }
        let section = if kind == ArtifactKind::Code { TEXT_SECTION } else { CONST_SECTION };
        symbol(symbols.name_offset(id)?, LOCAL, section, 0, address(place.start));
    }
    // Imports come from the first library.
    for id in symbols.imports() {
        symbol(symbols.name_offset(id)?, UNDEFINED, 0, 1 << 8, 0);
    }
    put(out, p.table.start, &table)?;
    put(out, p.symtab.start, &nlist)?;
    put(out, p.fixups.start, &fixups(p, symbols)?)?;
    // The stubs' symbols, then the pointers'.
    let numbers: Vec<u8> = (0..p.imports).filter_map(|i| i.checked_add(p.defined)).flat_map(u32::to_le_bytes).collect();
    put(out, p.indirect.start, &numbers)?;
    put(out, p.indirect.start.checked_add(p.imports.checked_mul(4)?)?, &numbers)?;
    put(out, p.strtab.start, symbols.text())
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
    table: u32,
    defined: u32,
    imports: u32,
    /// The room for growth, and where its free part starts.
    spare: Range<u32>,
    pub(super) free: u32,
    symtab: u32,
    strtab: Range<u32>,
    pub(super) signature: sign::Layout,
}

const SHORT: Malformed = Malformed("a load command is cut short");
const RANGE: Malformed = Malformed("a part lies outside the file");

/// What the load commands name.
#[derive(Default)]
struct Found {
    text: Option<Range<u32>>,
    stubs: Option<Range<u32>>,
    constants: Option<Range<u32>>,
    table: Option<Range<u32>>,
    symtab: Option<[u32; 4]>,
    uuid: Option<u32>,
    version: Option<[u32; 4]>,
    signature: Option<[u32; 2]>,
}

fn words<const N: usize>(b: &[u8], at: u32) -> Option<[u32; N]> {
    let mut out = [0; N];
    for (i, w) in (0u32..).zip(&mut out) {
        *w = le32(b, i.checked_mul(4)?.checked_add(at)?)?;
    }
    Some(out)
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
        let [symtab, symbols, strtab, strtab_size] = f.symtab.ok_or(missing)?;
        let [signed, signature_size] = f.signature.ok_or(missing)?;
        if signed.checked_add(signature_size).is_none_or(|end| end as usize != b.len()) {
            return Err(Malformed("the signature doesn't end the file"));
        }
        let signature = sign::read(b, signed, f.uuid.ok_or(missing)?)?;

        let all = 0..signed;
        let strtab = strtab..strtab.checked_add(strtab_size).ok_or(RANGE)?;
        let nlists = symbols.checked_mul(NLIST).and_then(|n| symtab.checked_add(n)).ok_or(RANGE)?;
        if ![&text, &stubs, &constants, &table, &strtab, &(symtab..nlists)].iter().all(|r| within(r, &all)) {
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
        let sizes = len(&table) == size && imports.checked_mul(STUB) == Some(len(&stubs));
        if !sizes || !within(&spare, &text) || spare.end != text.end || !within(&(free..free), &spare) {
            return Err(odd);
        }
        let map = Self { text, stubs, constants, table: table.start, defined, imports, spare, free, symtab, strtab, signature };
        map.check_entries(b).ok_or(Malformed("`__rok_link` and the symbols don't agree"))?;
        Ok(map)
    }

    /// Every defined symbol is at one of its two places, those are in its section, and homes don't overlap.
    fn check_entries(&self, b: &[u8]) -> Option<()> {
        let (mut code, mut data) = (self.text.start, self.constants.start);
        for i in 0..self.defined {
            let e = self.entry(b, i)?;
            let [_, kind, value, high] = words(b, self.nlist(i)?)?;
            let is_code = kind == u32::from_le_bytes([LOCAL, TEXT_SECTION, 0, 0]);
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
        }
        Some(())
    }

    pub(super) fn entry_at(&self, i: u32) -> Option<u32> {
        self.table.checked_add(TABLE_HEADER)?.checked_add(i.checked_mul(ENTRY)?)
    }

    pub(super) fn entry(&self, b: &[u8], i: u32) -> Option<Entry> {
        let [home, size, moved, moved_size] = words(b, self.entry_at(i)?)?;
        Some(Entry { home: home..home.checked_add(size)?, moved: moved..moved.checked_add(moved_size)? })
    }

    pub(super) fn is_code(&self, e: &Entry) -> bool {
        within(&e.home, &self.text)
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

    /// The address every reference to symbol `i` uses: a home, or an import's stub.
    pub(super) fn address(&self, b: &[u8], i: u32) -> Option<u32> {
        match i.checked_sub(self.defined) {
            None => Some(self.entry(b, i)?.home.start),
            Some(import) => self.stubs.start.checked_add(import.checked_mul(STUB)?),
        }
    }

    pub(super) fn origin(&self, i: u32) -> Origin {
        if i < self.defined { Origin::Rok } else { Origin::System }
    }

    pub(super) fn name<'b>(&self, b: &'b [u8], i: u32) -> Option<&'b [u8]> {
        let start = self.strtab.start.checked_add(le32(b, self.nlist(i)?)?)?;
        let rest = b.get(start as usize..self.strtab.end as usize)?;
        rest.get(..rest.iter().position(|c| *c == 0)?)
    }

    pub(super) fn names(&self, b: &[u8]) -> Result<NameIndex, Malformed> {
        let mut index = NameIndex::default();
        for i in 0..self.defined.saturating_add(self.imports) {
            let name = self.name(b, i).ok_or(Malformed("a symbol's name lies outside the names"))?;
            index.insert(hash_name(name), i);
        }
        Ok(index)
    }
}
