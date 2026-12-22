//! Imports from any system library: functions and data, strong and weak.

use rok::artifact::{Artifact, ArtifactId, Artifacts, Origin, Reloc, RelocKind, SymbolId};
use rok::link::{Image, Import, ImportKind, Libraries, Library, LibraryError, LinkError, PatchError, Relink, System, write};
use rok::target::Version;
use std::path::Path;
use std::process::Command;

use crate::program::{Code, MAIN, Program, Rng, movz, rok};
use crate::{BL, BODY, NOP, PINNED, TARGET, check, emulator, folder, framed, macho, options, patch, plain, run_signed, sha256, small};

pub(crate) const CORE_FOUNDATION: &str = "/System/Library/Frameworks/CoreFoundation.framework/Versions/A/CoreFoundation";
pub(crate) const SECURITY: &str = "/System/Library/Frameworks/Security.framework/Versions/A/Security";
const METAL: &str = "/System/Library/Frameworks/Metal.framework/Versions/A/Metal";
/// No system has it.
const MISSING: &str = "/System/Library/Frameworks/RokMissing.framework/Versions/A/RokMissing";
pub(crate) const LIB_SYSTEM: &str = "/usr/lib/libSystem.B.dylib";

const fn version(major: u16, minor: u8, patch: u8) -> Version {
    Version { major, minor, patch }
}

/// Older than any target, and later than any system.
const ALWAYS: Version = version(10, 0, 0);
const OLDEST: Version = TARGET.min_os;
const LATER: Version = version(999, 0, 0);

pub(crate) fn library(path: &str) -> Library<'_> {
    let (compatibility, current) = match path {
        CORE_FOUNDATION => (version(150, 0, 0), version(5027, 0, 69)),
        METAL => (version(1, 0, 0), version(382, 5, 3)),
        _ => (version(1, 0, 0), version(1, 0, 0)),
    };
    Library { path, compatibility, current }
}

pub(crate) fn function(name: &str) -> Import<'_> {
    Import { name, kind: ImportKind::Function, since: ALWAYS }
}

pub(crate) fn data(name: &str) -> Import<'_> {
    Import { kind: ImportKind::Data, ..function(name) }
}

fn weak(import: Import<'_>) -> Import<'_> {
    Import { since: LATER, ..import }
}

/// The library of each name the programs use, unless it is libSystem.
fn library_of(name: &str) -> &'static str {
    match name {
        "_MTLCreateSystemDefaultDevice" | "_MTLCopyAllDevices" | "_missing_metal" => METAL,
        "_missing_library" | "_missing_variable" => MISSING,
        "_SecTaskCreateFromSelf" | "_SecTaskCopyValueForEntitlement" => SECURITY,
        name if name.starts_with("_CF") || name.starts_with("_kCF") => CORE_FOUNDATION,
        _ => LIB_SYSTEM,
    }
}

/// What the test programs use, and more.
fn table() -> [(&'static str, Vec<Import<'static>>); 4] {
    [
        (METAL, vec![function("_MTLCreateSystemDefaultDevice"), function("_MTLCopyAllDevices")]),
        (MISSING, vec![weak(function("_missing_library")), weak(data("_missing_variable"))]),
        (LIB_SYSTEM, vec![weak(function("_missing_function")), function("_write"), weak(function("_getpid"))]),
        (CORE_FOUNDATION, vec![data("_kCFBooleanFalse"), data("_kCFBooleanTrue"), function("_CFBooleanGetValue")]),
    ]
}

pub(crate) fn system(table: &[(&str, Vec<Import<'_>>)]) -> System {
    let mut system = System::default();
    for (path, imports) in table {
        system.libraries.add(&library(path), imports).unwrap();
    }
    system
}

pub(crate) fn import(to: &mut Artifacts, name: &str) -> SymbolId {
    to.import(library_of(name), name).unwrap()
}

/// Loads an import's address into x0.
fn address(c: &mut Code, symbol: SymbolId) {
    c.reloc(0x9000_0000, RelocKind::PointerPage, symbol); // adrp x0
    c.reloc(0xf940_0000, RelocKind::PointerPageOffset, symbol); // ldr x0, [x0]
}

/// `cbz x0, .+8; mov x0, #1`: whether x0 was a pointer.
pub(crate) const IS_ANY: [u32; 2] = [0xb400_0040, 0xd280_0020];

/// Adds `name`: what `body` leaves in x0, 0 to 9, is written as a digit. Then it exits with 0.
pub(crate) fn digit(to: &mut Artifacts, name: &str, body: impl FnOnce(&mut Artifacts, &mut Code)) -> ArtifactId {
    let mut c = Code::new();
    c.local();
    body(to, &mut c);
    // add x0, x0, #'0'; str x0, [sp]; mov x0, #1; mov x1, sp; mov x2, #1
    c.words(&[0x9100_c000, 0xf900_03e0, movz(0, 1), 0x9100_03e1, movz(2, 1)]);
    c.call(import(to, "_write"));
    c.word(movz(0, 0));
    c.call(import(to, "_exit"));
    let symbol = rok(to, name);
    c.push(to, symbol)
}

/// `CFBooleanGetValue(kCFBooleanTrue)`: 1.
fn core_foundation(to: &mut Artifacts, c: &mut Code) {
    address(c, import(to, "_kCFBooleanTrue"));
    c.word(0xf940_0000); // ldr x0, [x0]
    c.call(import(to, "_CFBooleanGetValue"));
}

/// Whether there is a GPU: 1 or 0.
fn metal(to: &mut Artifacts, c: &mut Code) {
    c.call(import(to, "_MTLCreateSystemDefaultDevice"));
    c.words(&IS_ANY);
}

/// Whether the system has an import.
fn has(name: &'static str) -> impl Fn(&mut Artifacts, &mut Code) {
    move |to, c| {
        address(c, import(to, name));
        c.words(&IS_ANY);
    }
}

fn link(system: &System, make: impl FnOnce(&mut Artifacts)) -> Result<Image, LinkError> {
    let mut all = Artifacts::new(TARGET);
    make(&mut all);
    let entry = rok(&mut all, MAIN);
    let ids: Vec<ArtifactId> = all.ids().collect();
    Image::link_with(&[&all], &ids, &options(entry), system).map(|(image, _)| image)
}

/// A program that prints one digit.
pub(crate) fn printing(system: &System, body: impl FnOnce(&mut Artifacts, &mut Code)) -> Image {
    let image = link(system, |all| {
        digit(all, MAIN, body);
    });
    let image = image.unwrap();
    Image::parse(&TARGET, image.bytes().to_vec()).unwrap().verify().unwrap();
    image
}

type Body = fn(&mut Artifacts, &mut Code);

/// Programs, what each prints, and the libraries it loads after libSystem.
fn programs() -> Vec<(Image, u8, Vec<&'static str>)> {
    let system = system(&table());
    let all: Body = |to, c| {
        metal(to, c);
        has("_missing_library")(to, c);
        core_foundation(to, c);
    };
    vec![
        (printing(&system, core_foundation), b'1', vec![CORE_FOUNDATION]),
        (printing(&system, metal), b'1', vec![METAL]),
        // Imports that a later system adds, which this one doesn't have or, in the third, does.
        (printing(&system, has("_missing_function")), b'0', vec![]),
        (printing(&system, has("_missing_variable")), b'0', vec![MISSING]),
        (printing(&system, has("_getpid")), b'1', vec![]),
        (printing(&system, all), b'1', vec![CORE_FOUNDATION, METAL, MISSING]),
    ]
}

#[test]
fn a_program_uses_functions_and_data_of_the_libraries_the_table_names() {
    for (image, prints, libraries) in programs() {
        assert_eq!(emulator::run(image.bytes()), (vec![prints], 0));
        let loaded = macho::tables(image.bytes()).libraries;
        assert_eq!(loaded.iter().map(|l| l.path.as_str()).collect::<Vec<_>>(), [&[LIB_SYSTEM], &libraries[..]].concat());
        // One that only has symbols that may be missing may be missing.
        assert!(loaded.iter().all(|l| l.weak == (l.path == MISSING)));
    }
}

#[test]
#[cfg_attr(not(all(target_os = "macos", target_arch = "aarch64")), ignore = "needs macOS on Apple silicon: it runs the linked file")]
fn programs_that_use_core_foundation_and_metal_run_on_macos() {
    let path = folder("frameworks").join("program");
    for (i, (image, prints, libraries)) in programs().into_iter().enumerate() {
        write(&path, &image).unwrap();
        let (out, code) = run_signed(&path);
        println!("program {i} prints {}", String::from_utf8_lossy(&out));
        // A virtual machine may have no GPU.
        let no_gpu = libraries == [METAL] && out == b"0";
        assert!((out == [prints] || no_gpu) && code == 0, "program {i}: {out:?}, {code}");
    }
}

/// The program in the fixture: every kind of import from four libraries.
fn described() -> Image {
    programs().pop().unwrap().0
}

/// What `otool -L` and `dyld_info -linked_dylibs -imports -fixups` printed of that program on macOS 26.6.2, without
/// the lines that name the file. After a change, `the_systems_tools_read_the_imports_as_the_fixture_says_on_macos` prints the new one.
const TOOLS: &str = include_str!("../fixtures/imports.txt");

/// One space between words.
fn squeezed(text: &str) -> String {
    text.lines().map(|line| line.split_whitespace().collect::<Vec<_>>().join(" ") + "\n").collect()
}

#[test]
fn the_import_tables_say_what_the_systems_tools_read_in_them() {
    assert_eq!(macho::described(described().bytes()), squeezed(TOOLS));
}

#[test]
#[cfg_attr(not(all(target_os = "macos", target_arch = "aarch64")), ignore = "needs macOS on Apple silicon: it asks otool and dyld_info")]
fn the_systems_tools_read_the_imports_as_the_fixture_says_on_macos() {
    let path = folder("tools").join("program");
    write(&path, &described()).unwrap();
    let ask = |tool: &str, args: &[&str]| {
        let out = Command::new(tool).args(args).arg(&path).output().unwrap();
        assert!(out.status.success() && out.stderr.is_empty(), "{tool}: {}", String::from_utf8_lossy(&out.stderr));
        // The first line names the file.
        String::from_utf8(out.stdout).unwrap().split_once('\n').unwrap().1.to_string()
    };
    let said = ask("otool", &["-L"]) + &ask("dyld_info", &["-linked_dylibs", "-imports", "-fixups"]);
    assert_eq!(squeezed(&said), squeezed(TOOLS), "{said}");
}

/// Runs a program that can't start: what the system says.
fn killed(path: &Path, image: &Image) -> String {
    write(path, image).unwrap();
    let out = Command::new(path).output().unwrap();
    assert!(out.status.code().is_none() && out.stdout.is_empty(), "{}", out.status);
    String::from_utf8(out.stderr).unwrap()
}

#[test]
#[cfg_attr(not(all(target_os = "macos", target_arch = "aarch64")), ignore = "needs macOS on Apple silicon: it runs the linked file")]
fn a_missing_library_or_symbol_stops_the_program_by_name_on_macos() {
    let path = folder("missing").join("program");
    let system = system(&[(MISSING, vec![function("_missing_library")]), (METAL, vec![function("_missing_metal")])]);
    let run = |name: &'static str| killed(&path, &printing(&system, has(name)));
    let said = run("_missing_library");
    assert!(said.contains("Library not loaded") && said.contains(MISSING), "{said}");
    let said = run("_missing_metal");
    assert!(said.contains("Symbol not found: _missing_metal") && said.contains(METAL), "{said}");
    // A name without a library is looked for in libSystem.
    let said = run("_missing_system");
    assert!(said.contains("Symbol not found: _missing_system") && said.contains(LIB_SYSTEM), "{said}");
}

#[test]
fn what_the_table_lists_and_in_which_order_changes_nothing() {
    let mut table = table();
    let expected = described();
    for turn in 0..table.len() {
        table.rotate_left(1);
        table[turn].1.reverse();
        let system = system(&table);
        let image = printing(&system, |to, c| {
            metal(to, c);
            has("_missing_library")(to, c);
            core_foundation(to, c);
        });
        assert!(image.bytes() == expected.bytes());
        // And without any of it, the bytes are those of a link without a table, which ran on a Mac.
        let (all, entry) = small().build();
        let ids: Vec<ArtifactId> = all.ids().collect();
        let (image, _) = Image::link_with(&[&all], &ids, &options(entry), &system).unwrap();
        assert_eq!(sha256(image.bytes()), PINNED);
    }
}

#[test]
fn a_program_without_imports_has_the_bytes_it_had_before_there_were_libraries() {
    let nothing = link(&system(&table()), |all| {
        let main = rok(all, MAIN);
        all.push(plain(main, &framed(&[]))).unwrap();
    });
    // Both as before #41, but for the zeros after the names of the fixups (#157). The second imports `_write` and `_exit`.
    assert_eq!(sha256(nothing.unwrap().bytes()), "27d3c83d66d79abce81bc40d396224f44f14a42e94f806a0d8487e445c2075e8");
    let large = crate::link(&Program::random(&mut Rng(77), 2000, 60));
    assert_eq!(sha256(large.bytes()), "2aefe42fbd38bc460d3deda693afad83c931ed40f99ca939968bdfff4a632fb4");
}

#[test]
fn a_patch_uses_the_imports_of_the_file_and_a_new_one_needs_a_link() {
    let mut image = described();
    let before = image.clone();
    let mut refuse = |body: &dyn Fn(&mut Artifacts, &mut Code)| {
        let e = patch(&mut image, |a| digit(a, MAIN, body)).unwrap_err();
        assert!(image.bytes() == before.bytes(), "{e}");
        e
    };
    let new = |name: &str| PatchError::Relink(Relink::NewSymbol(name.to_string()));
    // Listed in the table, but not in use.
    assert_eq!(refuse(&|to, c| c.call(import(to, "_MTLCopyAllDevices"))), new(&format!("_MTLCopyAllDevices from {METAL}")));
    assert_eq!(refuse(&has("_kCFBooleanFalse")), new(&format!("_kCFBooleanFalse from {CORE_FOUNDATION}")));
    // A name the file has, from another library.
    let other = |to: &mut Artifacts, c: &mut Code| address(c, to.import(METAL, "_kCFBooleanTrue").unwrap());
    assert_eq!(refuse(&other), new(&format!("_kCFBooleanTrue from {METAL}")));
    let system = |to: &mut Artifacts, c: &mut Code| address(c, to.intern("_kCFBooleanTrue", Origin::System).unwrap());
    assert_eq!(refuse(&system), new("_kCFBooleanTrue"));
    let wrong = |e| matches!(e, PatchError::Link(LinkError::Relocation { .. }));
    assert!(wrong(refuse(&|to, c| c.call(import(to, "_kCFBooleanTrue")))), "a call of data");
    assert!(wrong(refuse(&|to, c| address(c, rok(to, MAIN)))), "a pointer to a function of rok's");

    // The two calls the other way round, more of them, and the address of a function that was only called.
    let mut long = |body: &dyn Fn(&mut Artifacts, &mut Code), prints| {
        patch(&mut image, |a| digit(a, MAIN, body)).unwrap();
        image.verify().unwrap();
        assert_eq!(emulator::run(image.bytes()), (vec![prints], 0));
        image.clone()
    };
    long(&|to, c| (0..20).for_each(|_| core_foundation(to, c)), b'1');
    long(&has("_MTLCreateSystemDefaultDevice"), b'1');
    long(&has("_missing_library"), b'0');
    assert!(
        long(
            &|to, c| {
                metal(to, c);
                has("_missing_library")(to, c);
                core_foundation(to, c);
            },
            b'1'
        )
        .spare()
            < before.spare()
    );
}

#[test]
#[cfg_attr(not(all(target_os = "macos", target_arch = "aarch64")), ignore = "needs macOS on Apple silicon: it runs the linked file")]
fn a_patched_function_calls_an_import_of_the_file_on_macos() {
    let path = folder("patched_imports").join("program");
    let mut image = printing(&system(&table()), core_foundation);
    write(&path, &image).unwrap();
    assert_eq!(run_signed(&path), (b"1".to_vec(), 0));
    // `2 * CFBooleanGetValue(kCFBooleanTrue) + 1`, which outgrows its place.
    patch(&mut image, |a| {
        digit(a, MAIN, |to, c| {
            core_foundation(to, c);
            c.words(&[0x8b00_0000, 0x9100_0400]); // add x0, x0, x0; add x0, x0, #1
            c.words(&[NOP; 20]);
        })
    })
    .unwrap();
    write(&path, &image).unwrap();
    assert_eq!(run_signed(&path), (b"3".to_vec(), 0));
}

/// A program that calls or loads many imports in a function that isn't run, and then does what `small` does.
fn many(libraries: usize, imports: usize) -> Result<Image, LinkError> {
    let names: Vec<String> = (0..imports).map(|i| format!("_missing{i}")).collect();
    let paths: Vec<String> = (0..libraries).map(|i| format!("/usr/lib/lib{i}.dylib")).collect();
    let mut system = System::default();
    for (i, path) in paths.iter().enumerate() {
        let of = |(k, name): (usize, _)| weak(if k % 3 == 0 { data(name) } else { function(name) });
        let imports: Vec<_> = names.iter().map(String::as_str).enumerate().skip(i).step_by(libraries).map(of).collect();
        system.libraries.add(&library(path), &imports).unwrap();
    }
    let (mut all, entry) = small().build();
    let mut c = Code::new();
    for (i, name) in names.iter().enumerate() {
        address(&mut c, all.import(&paths[i % libraries], name).unwrap());
    }
    let user = rok(&mut all, "user");
    c.push(&mut all, user);
    let mut ids: Vec<ArtifactId> = all.ids().collect();
    ids.rotate_right(1);
    Image::link_with(&[&all], &ids, &options(entry), &system).map(|(image, _)| image)
}

#[test]
fn many_imports_of_many_libraries_link_up_to_what_the_format_can_number() {
    // libSystem is one more. The pointers fill more than two pages.
    let image = many(239, 5000).unwrap();
    check(&image, &small());
    let tables = macho::tables(image.bytes());
    assert_eq!((tables.libraries.len(), tables.imports.len(), tables.binds.len()), (240, 5002, 5002));
    for import in tables.imports.iter().filter(|import| import.weak) {
        let i: usize = import.name.strip_prefix("_missing").unwrap().parse().unwrap();
        assert_eq!(tables.libraries[import.library - 1].path, format!("/usr/lib/lib{}.dylib", i % 239));
    }
    assert_eq!(many(240, 5000).map(|_| ()).unwrap_err(), LinkError::TooManyLibraries);
}

#[test]
fn a_wrong_use_of_an_import_is_an_error() {
    let system = system(&table());
    let with = |code: &[u32], relocs: &[(u32, RelocKind, &str, i32)]| {
        link(&system, |all| {
            let reloc = |&(i, kind, name, addend): &(u32, RelocKind, &str, i32)| {
                let target = if name.starts_with('_') { import(all, name) } else { rok(all, name) };
                Reloc { offset: BODY + 4 * i, kind, target, addend }
            };
            let relocs: Vec<Reloc> = relocs.iter().map(reloc).collect();
            let main = rok(all, MAIN);
            all.push(Artifact { relocs: &relocs, ..plain(main, &framed(code)) }).unwrap();
        })
        .map(|_| ())
    };
    let (adrp, ldr) = (0x9000_0000, 0xf940_0000);
    let (page, offset) = (RelocKind::PointerPage, RelocKind::PointerPageOffset);
    with(&[adrp, ldr], &[(0, page, "_kCFBooleanTrue", 0), (1, offset, "_kCFBooleanTrue", 0)]).unwrap();
    for (code, reloc) in [
        // Data is not called, and its address is not in the file.
        (BL, (0, RelocKind::Call, "_kCFBooleanTrue", 0)),
        (adrp, (0, RelocKind::Page, "_kCFBooleanTrue", 0)),
        // Only an import has a pointer, whole, and it is loaded.
        (adrp, (0, page, MAIN, 0)),
        (adrp, (0, page, "nothing", 0)),
        (adrp, (0, page, "_kCFBooleanTrue", 8)),
        (0x9100_0000, (0, offset, "_kCFBooleanTrue", 0)),
        (0xb940_0000, (0, offset, "_kCFBooleanTrue", 0)),
        (0xf900_0000, (0, offset, "_kCFBooleanTrue", 0)),
    ] {
        let e = with(&[code], &[reloc]).unwrap_err();
        assert!(matches!(e, LinkError::Relocation { offset: BODY, .. }), "{e}");
    }

    // An import that its library isn't listed with, or of a library that isn't listed.
    for (path, name) in [(METAL, "_kCFBooleanTrue"), ("/usr/lib/other.dylib", "_kCFBooleanTrue"), (CORE_FOUNDATION, "_CFBooleanGetvalue")] {
        let e = link(&system, |all| {
            digit(all, MAIN, |to, c| address(c, to.import(path, name).unwrap()));
        });
        assert_eq!(e.map(|_| ()).unwrap_err(), LinkError::NotListed(format!("{name} from {path}")));
    }
}

#[test]
fn one_name_of_several_libraries_is_an_import_of_each() {
    // Three libraries and rok itself have the name, of two kinds; the program uses it from two and its own.
    let name = "_missing_shared";
    let paths = ["/usr/lib/a.dylib", "/usr/lib/b.dylib", "/usr/lib/c.dylib"];
    let mut libraries = Libraries::default();
    libraries.add(&library(paths[0]), &[weak(function(name))]).unwrap();
    libraries.add(&library(paths[1]), &[weak(data(name))]).unwrap();
    libraries.add(&library(paths[2]), &[function(name)]).unwrap();
    let system = System { libraries, ..System::default() };
    let image = link(&system, |all| {
        digit(all, MAIN, |to, c| {
            for path in [paths[1], paths[0], paths[1]] {
                address(c, to.import(path, name).unwrap());
            }
            c.call(rok(to, name));
            c.word(movz(0, 4));
        });
        let own = rok(all, name);
        all.push(plain(own, &framed(&[]))).unwrap();
    });
    let mut image = image.unwrap();
    assert_eq!(emulator::run(image.bytes()), (b"4".to_vec(), 0));
    let imports = |image: &Image| {
        let tables = macho::tables(image.bytes());
        let row = |i: &macho::Import| (i.name.clone(), tables.libraries[i.library - 1].path.clone());
        tables.imports.iter().map(row).filter(|(n, _)| n == name).map(|(_, path)| path).collect::<Vec<_>>()
    };
    assert_eq!(imports(&image), paths[..2]);

    // A patch tells them apart too: a stub is only there for the first, which is the function.
    let mut patched = |path: &str| {
        patch(&mut image, |a| {
            digit(a, MAIN, |to, c| {
                c.word(0x1400_0002); // b .+8: over the call
                c.call(to.import(path, name).unwrap());
                c.word(movz(0, 5));
            })
        })
    };
    patched(paths[0]).unwrap();
    let e = patched(paths[1]).unwrap_err();
    assert!(matches!(e, PatchError::Link(LinkError::Relocation { .. })), "{e}");
    assert_eq!(patched(paths[2]).unwrap_err(), PatchError::Relink(Relink::NewSymbol(format!("{name} from {}", paths[2]))));
    assert_eq!(emulator::run(image.bytes()), (b"5".to_vec(), 0));
}

#[test]
fn a_symbol_as_old_as_the_oldest_system_is_strong_and_a_later_one_weak() {
    let after = Version { patch: OLDEST.patch + 1, ..OLDEST };
    for (since, expected) in [(ALWAYS, false), (OLDEST, false), (after, true)] {
        let system = system(&[(METAL, vec![Import { since, ..function("_MTLCreateSystemDefaultDevice") }])]);
        let tables = macho::tables(printing(&system, metal).bytes());
        let import = tables.imports.iter().find(|i| i.library == 2).unwrap();
        assert_eq!((import.weak, tables.libraries[1].weak), (expected, expected), "{since:?}");
    }
}

#[test]
fn a_table_with_a_wrong_line_is_refused_and_unchanged() {
    let mut libraries = Libraries::default();
    let metal = library(METAL);
    libraries.add(&metal, &[function("_a")]).unwrap();
    let differs = |name: &str| Err(LibraryError::Differs(name.to_string()));
    assert_eq!(libraries.add(&metal, &[function("_b"), data("_a")]), differs("_a"));
    assert_eq!(libraries.add(&metal, &[weak(function("_a"))]), differs("_a"));
    assert_eq!(libraries.add(&metal, &[function("_b"), data("_b")]), differs("_b"));
    // The same line again, as from two files, and another library with the name are right.
    libraries.add(&metal, &[function("_a"), function("_a")]).unwrap();
    libraries.add(&library(CORE_FOUNDATION), &[data("_a")]).unwrap();
    for name in ["", "a\0b"] {
        assert_eq!(libraries.add(&metal, &[function("_b"), function(name)]), Err(LibraryError::BadName));
    }
    for path in ["", "Metal", "/a\0b", &format!("/{}", "x".repeat(1023))] {
        assert_eq!(libraries.add(&library(path), &[]), Err(LibraryError::BadPath(path.to_string())));
    }
    let newer = Library { current: LATER, ..metal };
    assert_eq!(libraries.add(&newer, &[function("_b")]), Err(LibraryError::OtherVersion(METAL.to_string())));
    // None of them left `_b` behind.
    libraries.add(&metal, &[data("_b")]).unwrap();
}

#[test]
fn a_damaged_file_with_imports_is_an_error_and_never_a_panic() {
    let good = described();
    let body = |a: &mut Artifacts| digit(a, MAIN, core_foundation);
    let mut rng = Rng(41);
    let mut patched = 0;
    for _ in 0..3000 {
        let mut bytes = good.bytes().to_vec();
        let at = rng.below(1500);
        bytes[at] = [0, 0xff, 0x7f, 0x80, bytes[at] ^ 1][rng.below(5)];
        let Ok(mut image) = Image::parse(&TARGET, bytes) else { continue };
        assert!(image.bytes() == good.bytes() || image.verify().is_err(), "the change at {at} goes unseen");
        patched += usize::from(patch(&mut image, body).is_ok());
    }
    assert!(patched > 1000, "only {patched} patches were tried on a damaged file");
}

#[test]
fn a_name_without_a_library_is_a_function_of_libsystem() {
    let (all, entry) = Program::print("hello");
    let ids: Vec<ArtifactId> = all.ids().collect();
    let (image, _) = Image::link_with(&[&all], &ids, &options(entry), &system(&table()[..2])).unwrap();
    assert_eq!(emulator::run(image.bytes()), (b"hello".to_vec(), 0));
    assert_eq!(macho::tables(image.bytes()).libraries.len(), 1);
}
