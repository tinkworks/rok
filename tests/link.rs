//! The linker through its public functions (docs/link.md). Every test runs on any host, except those marked
//! `ignore` off Apple silicon, which run what was linked. Off a Mac, `emulator` runs it.

use std::fs;
use std::io::Read as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};

mod emulator;
mod program;

use program::{MAIN, PANIC, Program, Rng, Step, data_name, function_name};
use rok::artifact::{Artifact, ArtifactId, Artifacts, Origin, Reloc, RelocKind, SymbolId, Symbols};
use rok::link::{DEFAULT_SPARE, Image, LinkError, Options, PatchError, Relink, Wrote, write, write_patch};
use rok::target::{Arch, Environment, Features, ObjectFormat, Os, Target, Version};
use sha2::{Digest as _, Sha256};

const TARGET: Target = Target::AARCH64_MACOS;

fn options(entry: SymbolId) -> Options<'static> {
    Options { entry, identifier: "test", spare: DEFAULT_SPARE, threads: 2 }
}

fn link_with(p: &Program, change: impl FnOnce(&mut Options<'static>)) -> Image {
    let (symbols, artifacts, entry) = p.build();
    let mut options = options(entry);
    change(&mut options);
    Image::link(&TARGET, &symbols, &artifacts, &options).unwrap().0
}

fn link(p: &Program) -> Image {
    link_with(p, |_| {})
}

/// A program with a call, a constant and a message, the same in every run.
fn small() -> Program {
    let functions = vec![vec![Step::Mul(3), Step::Load(1)], vec![Step::Call(0), Step::Check, Step::Xor(0x55), Step::Call(0)]];
    Program { functions, data: vec![1, 0x1234_5678_9abc_def0], message: "hello from rok\n".to_string() }
}

/// Patches function `i` of `p`, or a constant, into the image.
fn patch(image: &mut Image, make: impl FnOnce(&mut Symbols, &mut Artifacts) -> ArtifactId) -> Result<rok::link::Patch, PatchError> {
    let (mut symbols, mut one) = (Symbols::new(), Artifacts::new());
    let id = make(&mut symbols, &mut one);
    image.patch(&symbols, &one, id)
}

fn patch_function(image: &mut Image, p: &Program, i: usize) -> Result<rok::link::Patch, PatchError> {
    patch(image, |symbols, one| p.function(symbols, one, i))
}

/// The image is whole: it reads back, its hashes are right, and it does what the program should.
fn check(image: &Image, p: &Program) {
    let read = Image::parse(&TARGET, image.bytes().to_vec()).unwrap();
    read.verify().unwrap();
    assert_eq!(read.spare(), image.spare());
    assert_eq!(emulator::run(image.bytes()), p.expected());
}

/// A folder of this test's own.
fn folder(test: &str) -> PathBuf {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("link").join(test);
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn a_linked_program_prints_and_exits_as_its_source_says() {
    check(&link(&small()), &small());
    let mut rng = Rng(1);
    for functions in [1, 2, 40, 300] {
        let p = Program::random(&mut rng, functions, 30);
        check(&link(&p), &p);
    }
}

#[test]
fn the_same_input_gives_the_same_bytes_with_any_number_of_threads() {
    let p = Program::random(&mut Rng(2), 400, 30);
    let one = link_with(&p, |o| o.threads = 1);
    for threads in [0, 1, 3, 8, 1000] {
        assert!(link_with(&p, |o| o.threads = threads).bytes() == one.bytes(), "{threads} threads");
    }
    assert!(link_with(&p, |o| o.identifier = "other").bytes() != one.bytes());
}

/// The bytes that `the_pinned_program_runs_on_macos` runs and `codesign` accepts, so a host without macOS
/// checks the same file. After a change to the format, run that test on a Mac before changing this.
const PINNED: &str = "97a86f1090296208afd4bb557e3fc3dfc70cceb5aca2dc868ba6dddcbcb1478c";

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().fold(String::new(), |hex, b| hex + &format!("{b:02x}"))
}

#[test]
fn the_pinned_programs_bytes_are_unchanged() {
    assert_eq!(sha256(link(&small()).bytes()), PINNED);
}

#[test]
fn model_200_random_patches_in_a_row_do_what_a_full_link_of_the_same_input_does() {
    let mut rng = Rng(3);
    let mut p = Program::random(&mut rng, 60, 20);
    let mut image = link_with(&p, |o| o.spare = 1 << 20);
    let (mut moved, mut stayed) = (0, 0);
    for _ in 0..200 {
        let done = random_patch(&mut rng, &mut p, &mut image);
        if done.moved {
            moved += 1;
        } else {
            stayed += 1;
        }
        assert!(done.pages <= 8, "{} pages", done.pages);
        check(&image, &p);
        assert_eq!(emulator::run(image.bytes()), emulator::run(link(&p).bytes()));
    }
    assert!(moved > 20 && stayed > 20, "{moved} moved, {stayed} stayed");
}

/// Changes one function to a random one, or one constant, in the program and in the image.
fn random_patch(rng: &mut Rng, p: &mut Program, image: &mut Image) -> rok::link::Patch {
    if rng.below(8) == 0 {
        let i = rng.below(p.data.len());
        p.data[i] = rng.next();
        return patch(image, |symbols, one| p.constant(symbols, one, i)).unwrap();
    }
    let i = rng.below(p.functions.len());
    p.functions[i] = Program::random_function(rng, i, 40);
    patch_function(image, p, i).unwrap()
}

#[test]
fn a_function_that_shrinks_goes_home_and_one_that_grows_again_reuses_its_room() {
    let mut p = small();
    let mut image = link(&p);
    let fresh = image.clone();
    let room = image.spare();

    p.functions[0] = vec![Step::Add(1); 50];
    assert!(patch_function(&mut image, &p, 0).unwrap().moved);
    check(&image, &p);
    let left = image.spare();
    assert!(left < room);

    p.functions[0] = small().functions[0].clone();
    assert!(!patch_function(&mut image, &p, 0).unwrap().moved);
    check(&image, &p);

    p.functions[0] = vec![Step::Xor(9); 55];
    assert!(patch_function(&mut image, &p, 0).unwrap().moved);
    check(&image, &p);
    assert_eq!(image.spare(), left);

    // The same code again, where it is already: the first page only, for the UUID, and no byte differs.
    let mut same = fresh.clone();
    assert_eq!(patch_function(&mut same, &small(), 0).unwrap().pages, 1);
    assert!(same.bytes() == fresh.bytes());
}

#[test]
fn what_a_patch_cannot_do_changes_nothing_and_a_full_link_does_it() {
    let mut p = small();
    let mut image = link_with(&p, |o| o.spare = 64);
    let before = image.clone();
    let mut refuse = |make: &dyn Fn(&mut Symbols, &mut Artifacts) -> ArtifactId| {
        let e = patch(&mut image, make).unwrap_err();
        assert!(image.bytes() == before.bytes() && image.spare() == before.spare(), "{e}");
        e
    };
    let new = |name: String| PatchError::Relink(Relink::NewSymbol(name));

    p.functions[0] = vec![Step::Add(1); 50];
    assert_eq!(refuse(&|s, a| p.function(s, a, 0)), PatchError::Relink(Relink::NoRoom));
    assert_eq!(refuse(&|s, a| Program::bytes(s, a, &data_name(0), &[0; 17])), PatchError::Relink(Relink::DataGrew));
    assert_eq!(refuse(&|s, a| Program::bytes(s, a, PANIC, &[0; 4])), PatchError::Relink(Relink::OtherKind));

    let mut more = small();
    more.functions.push(vec![Step::Load(7)]);
    more.functions[1] = vec![Step::Call(2)];
    more.functions[0] = vec![Step::Load(7)];
    assert_eq!(refuse(&|s, a| more.function(s, a, 2)), new(function_name(2)));
    assert_eq!(refuse(&|s, a| more.function(s, a, 1)), new(function_name(2)));
    assert_eq!(refuse(&|s, a| more.function(s, a, 0)), new(data_name(7)));

    // A name that is the system's in the file and rok's here, and a relocation on the wrong instruction.
    let nop = 0xd503_201fu32.to_le_bytes();
    let calls = |target| [Reloc { offset: 0, kind: RelocKind::Call, target, addend: 0 }];
    let code = |s: &mut Symbols, a: &mut Artifacts, target: SymbolId| {
        let symbol = s.intern(MAIN, Origin::Rok).unwrap();
        a.push(Artifact { symbol, relocs: &calls(target), ..plain(symbol, &nop) }).unwrap()
    };
    let write = refuse(&|s, a| {
        let write = s.intern("_write", Origin::Rok).unwrap();
        code(s, a, write)
    });
    assert_eq!(write, new("_write".to_string()));
    let bad = refuse(&|s, a| {
        let panic = s.intern(PANIC, Origin::Rok).unwrap();
        code(s, a, panic)
    });
    assert!(matches!(bad, PatchError::Link(LinkError::Relocation { offset: 0, .. })), "{bad}");

    check(&link(&p), &p);
    // What fits still can be patched.
    p.functions[0] = vec![Step::Add(7)];
    patch_function(&mut image, &p, 0).unwrap();
    check(&image, &p);
}

/// Code with nothing but its bytes.
fn plain(symbol: SymbolId, bytes: &[u8]) -> Artifact<'_> {
    Artifact {
        symbol,
        kind: rok::artifact::ArtifactKind::Code,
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
fn input_that_cannot_be_linked_is_an_error() {
    let (mut symbols, mut artifacts, entry) = small().build();
    let write = symbols.intern("_write", Origin::System).unwrap();
    let data = symbols.intern(&data_name(0), Origin::Rok).unwrap();
    let good = options(entry);
    let run = |s: &Symbols, a: &Artifacts, o: &Options<'_>| Image::link(&TARGET, s, a, o).map(|_| ()).unwrap_err();

    for entry in [write, data] {
        let is_entry = run(&symbols, &artifacts, &Options { entry, ..good });
        assert!(matches!(is_entry, LinkError::NoEntry(_)), "{is_entry}");
    }
    for identifier in ["", "a\0b", &"x".repeat(256)] {
        assert_eq!(run(&symbols, &artifacts, &Options { identifier, ..good }), LinkError::BadIdentifier);
    }
    assert_eq!(run(&symbols, &artifacts, &Options { spare: u32::MAX, ..good }), LinkError::TooLarge);
    assert_eq!(run(&symbols, &artifacts, &Options { spare: u32::MAX - 0x1_0000, ..good }), LinkError::TooLarge);
    // The stubs come after the spare room, too far for a call.
    let far = run(&symbols, &artifacts, &Options { spare: 129 << 20, ..good });
    assert!(matches!(far, LinkError::Relocation { .. }), "{far}");

    for target in [
        Target { arch: Arch::X86_64, ..TARGET },
        Target { os: Os::Ios, ..TARGET },
        Target { environment: Environment::Simulator, ..TARGET },
        Target { format: ObjectFormat::Elf, os: Os::Linux, ..TARGET },
        Target { page_size: 0, ..TARGET },
        Target { page_size: 0x1_0000, ..TARGET },
    ] {
        let e = Image::link(&target, &symbols, &artifacts, &good).map(|_| ()).unwrap_err();
        assert!(matches!(e, LinkError::Target(_)), "{e}");
    }

    let nop = 0xd503_201fu32.to_le_bytes();
    let missing = symbols.intern("missing", Origin::Rok).unwrap();
    let mut wide = artifacts.clone();
    wide.push(Artifact { align: 0x8000, ..plain(missing, &nop) }).unwrap();
    assert_eq!(run(&symbols, &wide, &good), LinkError::Alignment("missing".to_string()));
    let mut calls = artifacts.clone();
    let user = symbols.intern("user", Origin::Rok).unwrap();
    let reloc = [Reloc { offset: 0, kind: RelocKind::Call, target: missing, addend: 0 }];
    calls.push(Artifact { relocs: &reloc, ..plain(user, &0x9400_0000u32.to_le_bytes()) }).unwrap();
    assert_eq!(run(&symbols, &calls, &good), LinkError::Undefined("missing".to_string()));
    artifacts.push(plain(entry, &nop)).unwrap();
    assert_eq!(run(&symbols, &artifacts, &good), LinkError::Duplicate(MAIN.to_string()));
}

#[test]
fn a_program_that_imports_nothing_or_more_than_a_page_of_pointers_links() {
    let (mut symbols, mut artifacts) = (Symbols::new(), Artifacts::new());
    let entry = symbols.intern(MAIN, Origin::Rok).unwrap();
    artifacts.push(plain(entry, &0xd65f_03c0u32.to_le_bytes())).unwrap();
    let nothing = Image::link(&TARGET, &symbols, &artifacts, &options(entry)).unwrap().0;
    nothing.verify().unwrap();
    // 2048 pointers fill a page. The two that the program calls are the last.
    let mut many = Symbols::new();
    (0..5000).for_each(|i| assert_eq!(many.intern(&format!("_f{i}"), Origin::System).unwrap().index(), i));
    let p = small();
    let ((symbols, artifacts, entry), mut remapped) = (p.build(), Artifacts::new());
    let mut map = |id: SymbolId| many.intern(symbols.name(id), symbols.origin(id).unwrap()).unwrap();
    for a in artifacts.iter() {
        let relocs: Vec<Reloc> = a.relocs.iter().map(|r| Reloc { target: map(r.target), ..*r }).collect();
        remapped.push(Artifact { symbol: map(a.symbol), relocs: &relocs, ..a }).unwrap();
    }
    let entry = map(entry);
    let image = Image::link(&TARGET, &many, &remapped, &options(entry)).unwrap().0;
    check(&image, &p);
}

#[test]
fn damaged_and_foreign_files_are_errors_and_never_a_panic() {
    let p = small();
    let mut patched = link_with(&p, |o| o.spare = 4096);
    patch_function(&mut patched, &Program { functions: vec![vec![Step::Add(1); 50]], ..p.clone() }, 0).unwrap();
    let good = patched.bytes().to_vec();
    let parse = |bytes: Vec<u8>| Image::parse(&TARGET, bytes);

    for bytes in [vec![], vec![0; 31], vec![0xff; 5000], b"\xcf\xfa\xed\xfe".to_vec(), good[..good.len() - 1].to_vec(), {
        let mut longer = good.clone();
        longer.push(0);
        longer
    }] {
        assert!(parse(bytes).is_err());
    }
    for target in [
        Target { min_os: Version { major: 14, minor: 0, patch: 0 }, ..TARGET },
        Target { sdk: Version { major: 15, minor: 1, patch: 0 }, ..TARGET },
        Target { arch: Arch::X86_64, features: Features::BASELINE, ..TARGET },
    ] {
        assert!(Image::parse(&target, good.clone()).is_err());
    }

    let mut rng = Rng(4);
    let signed = good.len() - 32 * good.len().div_ceil(4096) - 200;
    let mut patched = 0;
    for round in 0..3000 {
        let mut bytes = good.clone();
        // Mostly the header, where the sizes and offsets are; else anywhere.
        let at = if round % 4 == 0 { rng.below(signed) } else { rng.below(1200) };
        let value = [0, 0xff, 0x7f, 0x80, bytes[at] ^ 1][rng.below(5)];
        let (first, last) = (at & !3, (at & !3) + 4);
        if round % 2 == 0 {
            bytes[at] = value;
        } else {
            bytes[first..last].fill(value);
        }
        if bytes == good {
            continue;
        }
        let Ok(mut image) = parse(bytes) else { continue };
        assert!(image.verify().is_err(), "the change at {at} goes unseen");
        // What comes out is no better than what went in, but it comes out.
        for functions in [vec![vec![Step::Add(3)]], vec![vec![Step::Add(3); 60]]] {
            patched += usize::from(patch_function(&mut image, &Program { functions, ..p.clone() }, 0).is_ok());
        }
    }
    assert!(patched > 1000, "only {patched} patches were tried on a damaged file");
    for len in (0..good.len()).step_by(97) {
        assert!(parse(good[..len].to_vec()).is_err());
    }
}

#[test]
fn a_patch_on_disk_is_a_new_file_with_the_images_bytes() {
    let path = folder("a_patch_on_disk").join("program");
    let mut p = small();
    let mut image = link(&p);
    write(&path, &image).unwrap();
    let mut running = fs::File::open(&path).unwrap();
    let first = image.bytes().to_vec();

    p.functions[0] = vec![Step::Add(1); 50];
    let change = patch_function(&mut image, &p, 0).unwrap();
    assert_eq!(write_patch(&path, &image, &change).unwrap(), Wrote::Changes);
    assert!(fs::read(&path).unwrap() == image.bytes());
    // Whoever had the old file open, as a running program has, still has it.
    let mut old = Vec::new();
    running.read_to_end(&mut old).unwrap();
    assert!(old == first);

    // The patch applied to the file before it, not to this one; and then to no file at all.
    for _ in 0..2 {
        assert_eq!(write_patch(&path, &image, &change).unwrap(), Wrote::Everything);
        assert!(fs::read(&path).unwrap() == image.bytes());
        fs::remove_file(&path).unwrap();
    }
    write(&path, &image).unwrap();
    #[cfg(unix)]
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&fs::metadata(&path).unwrap().permissions()) & 0o111, 0o111);
    assert!(write(&path.with_file_name("missing").join("program"), &image).is_err());
    let left: Vec<_> = fs::read_dir(path.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(left, ["program"], "no draft is left behind");
}

/// Runs the file, and asks `codesign` about it.
fn run_signed(path: &PathBuf) -> (Vec<u8>, i32) {
    let out = Command::new("codesign").args(["--verify", "--strict", "--verbose=4"]).arg(path).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let out = Command::new(path).output().unwrap();
    assert!(out.stderr.is_empty(), "{}", String::from_utf8_lossy(&out.stderr));
    (out.stdout, out.status.code().unwrap_or_else(|| panic!("killed: {}", out.status)))
}

#[test]
#[cfg_attr(not(all(target_os = "macos", target_arch = "aarch64")), ignore = "needs macOS on Apple silicon: it runs the linked file")]
fn the_pinned_program_runs_on_macos() {
    let path = folder("pinned").join("program");
    let image = link(&small());
    write(&path, &image).unwrap();
    assert_eq!(run_signed(&path), small().expected());
    assert_eq!(sha256(image.bytes()), PINNED);
}

#[test]
#[cfg_attr(not(all(target_os = "macos", target_arch = "aarch64")), ignore = "needs macOS on Apple silicon: it runs the linked file")]
fn two_hundred_patches_of_a_file_that_ran_all_run_on_macos() {
    let folder = folder("two_hundred_patches");
    let (path, relinked) = (folder.join("program"), folder.join("relinked"));
    let mut rng = Rng(5);
    let mut p = Program::random(&mut rng, 60, 20);
    let mut image = link_with(&p, |o| o.spare = 1 << 20);
    write(&path, &image).unwrap();
    assert_eq!(run_signed(&path), p.expected());
    for i in 1..=200 {
        let change = random_patch(&mut rng, &mut p, &mut image);
        assert_eq!(write_patch(&path, &image, &change).unwrap(), Wrote::Changes);
        assert_eq!(run_signed(&path), p.expected(), "patch {i}");
        if i % 20 == 0 {
            write(&relinked, &link(&p)).unwrap();
            assert_eq!(run_signed(&path), run_signed(&relinked));
        }
    }
}

#[test]
#[cfg_attr(not(all(target_os = "macos", target_arch = "aarch64")), ignore = "needs macOS on Apple silicon: it runs the linked file")]
fn a_patched_program_starts_while_the_old_one_runs_on_macos() {
    let path = folder("while_the_old_one_runs").join("program");
    // The old program waits: a pipe holds 64 KiB, and it writes more.
    let mut p = Program { message: "x".repeat(0xffff), ..small() };
    let mut image = link(&p);
    write(&path, &image).unwrap();
    let old = p.expected();
    let mut running = Command::new(&path).stdout(Stdio::piped()).spawn().unwrap();
    let mut out = vec![0; 4];
    let mut pipe = running.stdout.take().unwrap();
    pipe.read_exact(&mut out).unwrap();

    p.functions[0] = vec![Step::Add(1); 50];
    let change = patch_function(&mut image, &p, 0).unwrap();
    assert_eq!(write_patch(&path, &image, &change).unwrap(), Wrote::Changes);
    assert_eq!(run_signed(&path), p.expected());
    assert!(running.try_wait().unwrap().is_none(), "the old program still runs");
    pipe.read_to_end(&mut out).unwrap();
    assert_eq!((out, running.wait().unwrap().code()), (old.0, Some(old.1)));
}
