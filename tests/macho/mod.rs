//! Reads a linked file's tables as the system does, and shares no code with the linker: the libraries, the
//! imports, the pointers to bind and the signature. It can say them as `otool` and `dyld_info` do.

use std::fmt::Write as _;

pub(crate) const BASE: u64 = 1 << 32;

pub(crate) fn u32_at(b: &[u8], at: u64) -> u32 {
    let at = usize::try_from(at).unwrap();
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

pub(crate) fn u64_at(b: &[u8], at: u64) -> u64 {
    u64::from(u32_at(b, at)) | u64::from(u32_at(b, at + 4)) << 32
}

pub(crate) fn text(b: &[u8], at: u64) -> String {
    let rest = &b[usize::try_from(at).unwrap()..];
    String::from_utf8(rest[..rest.iter().position(|c| *c == 0).unwrap()].to_vec()).unwrap()
}

/// Every load command's number and offset.
fn commands(b: &[u8]) -> Vec<(u32, u64)> {
    let mut at = 32;
    let mut one = |_| {
        let this = (u32_at(b, at), at);
        at += u64::from(u32_at(b, at + 4));
        this
    };
    (0..u32_at(b, 16)).map(&mut one).collect()
}

/// The load command `id` of the file, by its offset.
pub(crate) fn command(b: &[u8], id: u32) -> u64 {
    commands(b).iter().find(|(command, _)| *command == id).unwrap().1
}

pub(crate) struct Library {
    pub(crate) path: String,
    pub(crate) weak: bool,
    /// Compatibility, then current.
    versions: [u32; 2],
}

pub(crate) struct Import {
    pub(crate) name: String,
    /// From 1.
    pub(crate) library: usize,
    pub(crate) weak: bool,
}

pub(crate) struct Tables {
    /// Start, end, file offset, protection.
    pub(crate) segments: Vec<(u64, u64, u64, u32)>,
    /// Segment, section, start, size, type, first indirect symbol.
    pub(crate) sections: Vec<(String, String, u64, u64, u32, u32)>,
    pub(crate) libraries: Vec<Library>,
    pub(crate) imports: Vec<Import>,
    /// Each pointer's address, and the number of its import.
    pub(crate) binds: Vec<(u64, usize)>,
}

fn name16(b: &[u8], at: u64) -> String {
    let at = usize::try_from(at).unwrap();
    String::from_utf8(b[at..at + 16].iter().copied().take_while(|c| *c != 0).collect()).unwrap()
}

pub(crate) fn tables(b: &[u8]) -> Tables {
    let mut out = Tables { segments: vec![], sections: vec![], libraries: vec![], imports: vec![], binds: vec![] };
    for (id, at) in commands(b) {
        match id {
            0x19 => {
                let start = u64_at(b, at + 24);
                out.segments.push((start, start + u64_at(b, at + 32), u64_at(b, at + 40), u32_at(b, at + 60)));
                for s in (0..u64::from(u32_at(b, at + 64))).map(|i| at + 72 + 80 * i) {
                    let (start, size) = (u64_at(b, s + 32), u64_at(b, s + 40));
                    out.sections.push((name16(b, s + 16), name16(b, s), start, size, u32_at(b, s + 64) & 0xff, u32_at(b, s + 68)));
                }
            }
            0xc | 0x8000_0018 => out.libraries.push(Library {
                path: text(b, at + u64::from(u32_at(b, at + 8))),
                weak: id != 0xc,
                versions: [u32_at(b, at + 20), u32_at(b, at + 16)],
            }),
            _ => {}
        }
    }
    // The chained fixups: every segment's pages, each a chain of pointers to bind.
    let fixups = u64::from(u32_at(b, command(b, 0x8000_0034) + 8));
    let part = |i| fixups + u64::from(u32_at(b, fixups + i));
    let (starts, imports, names) = (part(4), part(8), part(12));
    for i in 0..u64::from(u32_at(b, fixups + 16)) {
        let import = u32_at(b, imports + 4 * i);
        let library = (import & 0xff) as usize;
        assert!((1..=out.libraries.len()).contains(&library), "a library of the file");
        out.imports.push(Import { name: text(b, names + u64::from(import >> 9)), library, weak: import & 0x100 != 0 });
    }
    assert_eq!(u32_at(b, starts) as usize, out.segments.len());
    for segment in 0..out.segments.len() as u64 {
        let info = match u32_at(b, starts + 4 + 4 * segment) {
            0 => continue,
            offset => starts + u64::from(offset),
        };
        let page_size = u64::from(u32_at(b, info + 4) & 0xffff);
        let start = u64_at(b, info + 8);
        assert_eq!(BASE + start, out.segments[usize::try_from(segment).unwrap()].0);
        for page in 0..u64::from(u32_at(b, info + 20) & 0xffff) {
            let first = u32_at(b, info + 22 + 2 * page) & 0xffff;
            if first == 0xffff {
                continue;
            }
            let mut pointer = start + page * page_size + u64::from(first);
            loop {
                assert_eq!((pointer - start) / page_size, page, "a chain runs on into the next page");
                let value = u64_at(b, pointer);
                assert_eq!(value >> 63, 1, "every pointer is a bind");
                out.binds.push((BASE + pointer, usize::try_from(value & 0xff_ffff).unwrap()));
                match (value >> 51) & 0xfff {
                    0 => break,
                    // A chain ends with its page: the system starts the next page's chain itself.
                    next => pointer += 4 * next,
                }
            }
        }
    }
    check_symbols(b, &out);
    check_last_segment(b);
    out
}

/// The parts of `__LINKEDIT`, the file's last segment, each start where the one before ends, in the order that Apple's `strip` asks for:
/// the fixups, the symbols, the indirect symbols, the names and, on the next multiple of 16, the signature, which ends the file.
/// Gives the place of the names.
pub(crate) fn check_last_segment(b: &[u8]) -> u64 {
    let (symtab, dysymtab) = (command(b, 2), command(b, 0xb));
    let word = |at| u64::from(u32_at(b, at));
    let range = |id| (word(command(b, id) + 8), word(command(b, id) + 12));
    let (segment, _) = commands(b).into_iter().rfind(|(id, _)| *id == 0x19).map(|(_, at)| (u64_at(b, at + 40), at)).unwrap();
    let (fixups, signature) = (range(0x8000_0034), range(0x1d));
    let mut end = segment;
    for (part, start, size) in [
        ("fixups", fixups.0, fixups.1),
        ("symbols", word(symtab + 8), 16 * word(symtab + 12)),
        ("indirect symbols", word(dysymtab + 56), 4 * word(dysymtab + 60)),
        ("names", word(symtab + 16), word(symtab + 20)),
        ("signature", signature.0, signature.1),
    ] {
        let expected = if part == "signature" { end.next_multiple_of(16) } else { end };
        assert_eq!(start, expected, "where the {part} start");
        end = start + size;
    }
    assert_eq!(end, b.len() as u64);
    // The symbols' and the fixups' fields are of 8 and 4 bytes.
    assert!(word(symtab + 8).is_multiple_of(8) && word(dysymtab + 56).is_multiple_of(4));
    word(symtab + 16)
}

/// The symbol table and the indirect one say the same of each import as the fixups.
fn check_symbols(b: &[u8], tables: &Tables) {
    let (symtab, dysymtab) = (command(b, 2), command(b, 0xb));
    let word = |at| u64::from(u32_at(b, at));
    let (rows, names, first) = (word(symtab + 8), word(symtab + 16), word(dysymtab + 24));
    assert_eq!(word(dysymtab + 28), tables.imports.len() as u64);
    for (import, i) in tables.imports.iter().zip(first..) {
        let row = rows + 16 * i;
        assert_eq!(text(b, names + word(row)), import.name);
        let expected = 1 | u32::try_from(import.library).unwrap() << 24 | if import.weak { 0x40 << 16 } else { 0 };
        assert_eq!((u32_at(b, row + 4), u64_at(b, row + 8)), (expected, 0), "{}", import.name);
    }
    // Stubs (type 8), then pointers (type 6): entry after entry, each an import in the fixups' order.
    let mut listed = 0;
    for (.., size, kind, reserved) in tables.sections.iter().filter(|s| s.4 == 8 || s.4 == 6) {
        assert_eq!(u64::from(*reserved), listed);
        let count = (size / if *kind == 8 { 12 } else { 8 }).min(tables.imports.len() as u64);
        for i in 0..count {
            assert_eq!(word(word(dysymtab + 56) + 4 * (listed + i)), first + i);
        }
        listed += count;
    }
    assert_eq!(word(dysymtab + 60), listed);
}

fn version(v: u32) -> String {
    format!("{}.{}.{}", v >> 16, (v >> 8) & 0xff, v & 0xff)
}

/// What `otool -L`, then `dyld_info -linked_dylibs -imports -fixups` print of the file, one space between words
/// and without the lines that name the file.
pub(crate) fn described(b: &[u8]) -> String {
    let t = tables(b);
    let short = |i: usize| {
        let name = t.libraries[i - 1].path.rsplit('/').next().unwrap();
        name.split('.').next().unwrap().to_string()
    };
    let mut out = String::new();
    for l in &t.libraries {
        let weak = if l.weak { ", weak" } else { "" };
        let [old, new] = l.versions.map(version);
        writeln!(out, "{} (compatibility version {old}, current version {new}{weak})", l.path).unwrap();
    }
    out += "-linked_dylibs:\nattributes load path\n";
    for l in &t.libraries {
        writeln!(out, "{}{}", if l.weak { "weak-link " } else { "" }, l.path).unwrap();
    }
    out += "-imports:\n";
    for (i, import) in t.imports.iter().enumerate() {
        let weak = if import.weak { " [weak-import]" } else { "" };
        writeln!(out, "{i:#06x} {}{weak} (from {})", import.name, short(import.library)).unwrap();
    }
    out += "-fixups:\nsegment section address type target\n";
    for (at, i) in &t.binds {
        let (segment, section, ..) = t.sections.iter().find(|s| (s.2..s.2 + s.3).contains(at)).unwrap();
        let import = &t.imports[*i];
        let weak = if import.weak { " [weak-import]" } else { "" };
        writeln!(out, "{segment} {section} {at:#X} bind {}/{}{weak}", short(import.library), import.name).unwrap();
    }
    out
}

fn be(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(b[at..at + 4].try_into().unwrap())
}

/// A signature's blobs by kind, in their order. The first is the code directory.
pub(crate) struct Signature {
    pub(crate) blobs: Vec<(u32, Vec<u8>)>,
}

pub(crate) fn signature(b: &[u8]) -> Signature {
    let start = u32_at(b, command(b, 0x1d) + 8) as usize;
    let b = &b[start..];
    assert_eq!(be(b, 0), 0xfade_0cc0);
    let one = |i: usize| {
        let at = be(b, 16 + 8 * i) as usize;
        (be(b, 12 + 8 * i), b[at..at + be(b, at + 4) as usize].to_vec())
    };
    Signature { blobs: (0..be(b, 8) as usize).map(one).collect() }
}

impl Signature {
    /// The code directory before the pages' hashes, with the fields left out that depend on the file's size: its
    /// own size, how many pages there are and how many bytes they are.
    pub(crate) fn directory(&self) -> Vec<u8> {
        let directory = &self.blobs[0].1;
        let mut head = directory[..be(directory, 16) as usize].to_vec();
        for at in [4, 28, 32] {
            head[at..at + 4].fill(0);
        }
        head
    }

    /// The hash that the code directory has for a kind of blob, or for page `-kind`.
    pub(crate) fn special(&self, kind: usize) -> &[u8] {
        let directory = &self.blobs[0].1;
        let at = be(directory, 16) as usize - 32 * kind;
        &directory[at..at + 32]
    }
}
