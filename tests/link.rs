//! The linker through its public functions (docs/link.md). Every test runs on any host, except those marked
//! `ignore` off Apple silicon, which run what was linked. Off a Mac, `emulator` runs it.

use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

mod emulator;
mod entitlements;
mod imports;
mod macho;
mod program;
mod strip;

use program::{MAIN, PANIC, Program, Rng, Step, data_name, function_name};
use rok::artifact::{Artifact, ArtifactId, ArtifactKind, Artifacts, Origin, Prologue, Reloc, RelocKind, SymbolId};
use rok::link::{DEFAULT_SPARE, Image, LinkError, Options, Patch, PatchError, Relink, write};
use rok::target::{Arch, Environment, Features, ObjectFormat, Os, Target, Version};
use sha2::{Digest as _, Sha256};

const TARGET: Target = Target::AARCH64_MACOS;

fn options(entry: SymbolId) -> Options<'static> {
    Options { entry, identifier: "test", spare: DEFAULT_SPARE, threads: 2 }
}

fn link_with(p: &Program, change: impl FnOnce(&mut Options<'static>)) -> Image {
    let (artifacts, entry) = p.build();
    let mut options = options(entry);
    change(&mut options);
    link_all(&artifacts, &options).unwrap()
}

/// Links every artifact, in the order they were pushed.
fn link_all(artifacts: &Artifacts, options: &Options<'_>) -> Result<Image, LinkError> {
    let ids: Vec<ArtifactId> = artifacts.ids().collect();
    Image::link(&[artifacts], &ids, options).map(|(image, _)| image)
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
fn patch(image: &mut Image, make: impl FnOnce(&mut Artifacts) -> ArtifactId) -> Result<Patch, PatchError> {
    let mut one = Artifacts::new(TARGET);
    let id = make(&mut one);
    image.patch(&[&one], &[id])
}

fn patch_function(image: &mut Image, p: &Program, i: usize) -> Result<Patch, PatchError> {
    patch(image, |one| p.function(one, i))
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
const PINNED: &str = "2024c0b3df7e6d4fb4a145840b9e3fb3ab2958481607a028e81fab13e3d13079";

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
        if done.moved > 0 {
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
fn random_patch(rng: &mut Rng, p: &mut Program, image: &mut Image) -> Patch {
    if rng.below(8) == 0 {
        let i = rng.below(p.data.len());
        p.data[i] = rng.next();
        return patch(image, |one| p.constant(one, i)).unwrap();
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
    assert_eq!(patch_function(&mut image, &p, 0).unwrap().moved, 1);
    check(&image, &p);
    let left = image.spare();
    assert!(left < room);

    p.functions[0] = small().functions[0].clone();
    assert_eq!(patch_function(&mut image, &p, 0).unwrap().moved, 0);
    check(&image, &p);

    p.functions[0] = vec![Step::Xor(9); 55];
    assert_eq!(patch_function(&mut image, &p, 0).unwrap().moved, 1);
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
    let mut refuse = |make: &dyn Fn(&mut Artifacts) -> ArtifactId| {
        let e = patch(&mut image, make).unwrap_err();
        assert!(image.bytes() == before.bytes() && image.spare() == before.spare(), "{e}");
        e
    };
    let new = |name: String| PatchError::Relink(Relink::NewSymbol(name));

    p.functions[0] = vec![Step::Add(1); 50];
    assert_eq!(refuse(&|a| p.function(a, 0)), PatchError::Relink(Relink::NoRoom));
    assert_eq!(refuse(&|a| Program::bytes(a, &data_name(0), &[0; 17])), PatchError::Relink(Relink::DataGrew));
    assert_eq!(refuse(&|a| Program::bytes(a, PANIC, &[0; 4])), PatchError::Relink(Relink::OtherKind));

    let mut more = small();
    more.functions.push(vec![Step::Load(7)]);
    more.functions[1] = vec![Step::Call(2)];
    more.functions[0] = vec![Step::Load(7)];
    assert_eq!(refuse(&|a| more.function(a, 2)), new(function_name(2)));
    assert_eq!(refuse(&|a| more.function(a, 1)), new(function_name(2)));
    assert_eq!(refuse(&|a| more.function(a, 0)), new(data_name(7)));

    // A name that is the system's in the file and rok's here, and a relocation on the wrong instruction.
    let nop = framed(&[NOP]);
    let calls = |target| [Reloc { offset: BODY, kind: RelocKind::Call, target, addend: 0 }];
    let code = |a: &mut Artifacts, target: SymbolId| {
        let symbol = a.intern(MAIN, Origin::Rok).unwrap();
        a.push(Artifact { symbol, relocs: &calls(target), ..plain(symbol, &nop) }).unwrap()
    };
    let write = refuse(&|a| {
        let write = a.intern("_write", Origin::Rok).unwrap();
        code(a, write)
    });
    assert_eq!(write, new("_write".to_string()));
    let bad = refuse(&|a| {
        let panic = a.intern(PANIC, Origin::Rok).unwrap();
        code(a, panic)
    });
    assert!(matches!(bad, PatchError::Link(LinkError::Relocation { offset: BODY, .. })), "{bad}");

    check(&link(&p), &p);
    // What fits still can be patched.
    p.functions[0] = vec![Step::Add(7)];
    patch_function(&mut image, &p, 0).unwrap();
    check(&image, &p);
}

const NOP: u32 = 0xd503_201f;
const BL: u32 = 0x9400_0000;
const RET: u32 = 0xd65f_03c0;
/// Where the body starts in what `framed` makes.
const BODY: u32 = 8;

/// The code of a function with the smallest frame: `stp x29, x30, [sp, #-16]!; mov x29, sp`, the body, then
/// `ldp x29, x30, [sp], #16; ret`.
fn framed(body: &[u32]) -> Vec<u8> {
    [&[0xa9bf_7bfd, 0x9100_03fd], body, &[0xa8c1_7bfd, RET]].concat().iter().flat_map(|w| w.to_le_bytes()).collect()
}

/// A function of what `framed` makes, and nothing else.
fn plain(symbol: SymbolId, bytes: &[u8]) -> Artifact<'_> {
    Artifact {
        symbol,
        kind: ArtifactKind::Code,
        align: 4,
        bytes,
        relocs: &[],
        bindings: &[],
        source_map: &[],
        prologue: Some(Prologue { frame_at: BODY, end: BODY, saved: 0 }),
        epilogues: &[],
        frame_size: 16,
        calls_indirectly: false,
    }
}

#[test]
fn input_that_cannot_be_linked_is_an_error() {
    let store = || {
        let (mut all, entry) = small().build();
        let new = |all: &mut Artifacts, name| all.intern(name, Origin::Rok).unwrap();
        let (missing, user) = (new(&mut all, "missing"), new(&mut all, "user"));
        (all, entry, missing, user)
    };
    let (mut artifacts, entry, missing, _) = store();
    let write = artifacts.intern("_write", Origin::System).unwrap();
    let data = artifacts.intern(&data_name(0), Origin::Rok).unwrap();
    let good = options(entry);
    let run = |a: &Artifacts, o: &Options<'_>| link_all(a, o).map(|_| ()).unwrap_err();

    let mut elsewhere = Artifacts::new(TARGET);
    let elsewhere = elsewhere.intern(MAIN, Origin::Rok).unwrap();
    for entry in [write, data, missing, elsewhere] {
        let is_entry = run(&artifacts, &Options { entry, ..good });
        assert!(matches!(is_entry, LinkError::NoEntry(_)), "{is_entry}");
    }
    for identifier in ["", "a\0b", &"x".repeat(256)] {
        assert_eq!(run(&artifacts, &Options { identifier, ..good }), LinkError::BadIdentifier);
    }
    assert_eq!(run(&artifacts, &Options { spare: u32::MAX, ..good }), LinkError::TooLarge);
    assert_eq!(run(&artifacts, &Options { spare: u32::MAX - 0x1_0000, ..good }), LinkError::TooLarge);
    // The stubs come after the spare room, too far for a call.
    let far = run(&artifacts, &Options { spare: 129 << 20, ..good });
    assert!(matches!(far, LinkError::Relocation { .. }), "{far}");

    for target in [
        Target { arch: Arch::X86_64, ..TARGET },
        Target { os: Os::Ios, ..TARGET },
        Target { environment: Environment::Simulator, ..TARGET },
        Target { format: ObjectFormat::Elf, os: Os::Linux, ..TARGET },
        Target { page_size: 0, ..TARGET },
        Target { page_size: 0x1000, ..TARGET },
        Target { page_size: 0x2000, ..TARGET },
        Target { page_size: 0x1_0000, ..TARGET },
    ] {
        let mut other = Artifacts::new(target);
        let entry = other.intern(MAIN, Origin::Rok).unwrap();
        other.push(plain(entry, &framed(&[]))).unwrap();
        let e = run(&other, &options(entry));
        assert!(matches!(e, LinkError::Target(_)), "{e}");
        let both = Image::link(&[&artifacts, &other], &[], &good).map(|_| ()).unwrap_err();
        assert!(matches!(both, LinkError::Target(_)), "{both}");
    }

    // One more function than the program has.
    let code = framed(&[BL]);
    let more = |make: &dyn Fn(&mut Artifacts, SymbolId, SymbolId, SymbolId)| {
        let (mut all, entry, missing, user) = store();
        make(&mut all, entry, missing, user);
        run(&all, &options(entry))
    };
    let wide = more(&|all, _, missing, _| {
        all.push(Artifact { align: 0x8000, ..plain(missing, &code) }).unwrap();
    });
    assert_eq!(wide, LinkError::Alignment("missing".to_string()));
    let undefined = more(&|all, _, target, user| {
        let reloc = [Reloc { offset: BODY, kind: RelocKind::Call, target, addend: 0 }];
        all.push(Artifact { relocs: &reloc, ..plain(user, &code) }).unwrap();
    });
    assert_eq!(undefined, LinkError::Undefined("missing".to_string()));
    let own = more(&|all, _, _, _| {
        let write = all.intern("_write", Origin::System).unwrap();
        all.push(plain(write, &code)).unwrap();
    });
    assert_eq!(own, LinkError::Duplicate("_write".to_string()));
    let twice = more(&|all, entry, _, _| {
        all.push(plain(entry, &code)).unwrap();
    });
    assert_eq!(twice, LinkError::Duplicate(MAIN.to_string()));

    let first = artifacts.ids().next().unwrap();
    let (other, ..) = store();
    let last = other.ids().last().unwrap();
    for (stores, ids, why) in [
        (&[&artifacts][..], [first, first], LinkError::Duplicate(MAIN.to_string())),
        (&[&artifacts], [first, last], LinkError::NoArtifact),
        (&[], [first, last], LinkError::NoArtifact),
    ] {
        assert_eq!(Image::link(stores, &ids, &good).map(|_| ()).unwrap_err(), why);
    }
}

#[test]
fn a_program_that_imports_nothing_or_more_than_a_page_of_pointers_links() {
    let mut artifacts = Artifacts::new(TARGET);
    let entry = artifacts.intern(MAIN, Origin::Rok).unwrap();
    artifacts.push(plain(entry, &framed(&[]))).unwrap();
    // An empty constant, with neither room nor stubs between it and the code, is data still.
    let empty = |a: &mut Artifacts| a.constant(b"", 1).unwrap().1;
    empty(&mut artifacts);
    let mut nothing = link_all(&artifacts, &Options { spare: 0, ..options(entry) }).unwrap();
    nothing.verify().unwrap();
    let before = nothing.bytes().to_vec();
    assert_eq!(patch(&mut nothing, empty).unwrap(), Patch { moved: 0, pages: 1 });
    assert!(nothing.bytes() == before);

    // 2048 pointers fill a page. A function that nothing calls comes first and uses 5000, so that those the
    // program calls are the last.
    let p = small();
    let (mut artifacts, entry) = p.build();
    let mut call = |i: u32| {
        let target = artifacts.intern(&format!("_f{i}"), Origin::System).unwrap();
        Reloc { offset: BODY + 4 * i, kind: RelocKind::Call, target, addend: 0 }
    };
    let relocs: Vec<Reloc> = (0..5000).map(&mut call).collect();
    let user = artifacts.intern("user", Origin::Rok).unwrap();
    artifacts.push(Artifact { relocs: &relocs, ..plain(user, &framed(&vec![BL; 5000])) }).unwrap();
    let mut ids: Vec<ArtifactId> = artifacts.ids().collect();
    ids.rotate_right(1);
    check(&Image::link(&[&artifacts], &ids, &options(entry)).unwrap().0, &p);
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
    patch_function(&mut image, &p, 0).unwrap();
    write(&path, &image).unwrap();
    assert!(fs::read(&path).unwrap() == image.bytes());
    // Whoever had the old file open, as a running program has, still has it.
    let mut old = Vec::new();
    running.read_to_end(&mut old).unwrap();
    assert!(old == first);
    #[cfg(unix)]
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&fs::metadata(&path).unwrap().permissions()) & 0o111, 0o111);

    assert!(write(&path.with_file_name("missing").join("program"), &image).is_err());
    let folder = path.with_file_name("folder");
    fs::create_dir(&folder).unwrap();
    assert!(write(&folder, &image).is_err(), "a folder can't be replaced");
    assert_eq!(files(&path), ["folder", "program"], "no draft is left behind");
}

/// The names in the file's folder.
fn files(path: &Path) -> Vec<String> {
    let entries = fs::read_dir(path.parent().unwrap()).unwrap();
    let mut names: Vec<_> = entries.map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    names
}

#[test]
fn a_write_removes_the_drafts_that_killed_writers_left_and_no_live_one() {
    let path = folder("left_behind").join("program");
    let draft = |n| path.with_file_name(format!(".program.{n}.rok-draft"));
    // Nobody holds the first two. A writer is at work on the third, and the last are other programs'.
    fs::write(draft(0), "left").unwrap();
    fs::write(draft(5), "left").unwrap();
    fs::write(draft(2), "live").unwrap();
    let live = fs::File::open(draft(2)).unwrap();
    live.lock().unwrap();
    let others = [".other.0.rok-draft", ".program.exe.0.rok-draft", ".program.0.tmp", "program.0.rok-draft"];
    for name in others {
        fs::write(path.with_file_name(name), "other").unwrap();
    }
    write(&path, &link(&small())).unwrap();
    let mut kept = others.to_vec();
    kept.extend([".program.2.rok-draft", "program"]);
    kept.sort_unstable();
    assert_eq!(files(&path), kept);
    assert_eq!(fs::read(draft(2)).unwrap(), b"live");
}

#[test]
#[cfg(unix)]
fn regression_a_planted_draft_leads_no_write_to_another_file() {
    let path = folder("planted").join("program");
    let draft = |n| path.with_file_name(format!(".program.{n}.rok-draft"));
    let (victim, linked) = (path.with_file_name("victim"), path.with_file_name("linked"));
    fs::write(&victim, "precious").unwrap();
    fs::write(&linked, "precious").unwrap();
    // Links to a file, to nothing and to a folder; the file itself under a second name; and a folder.
    std::os::unix::fs::symlink(&victim, draft(0)).unwrap();
    std::os::unix::fs::symlink(path.with_file_name("nothing"), draft(1)).unwrap();
    std::os::unix::fs::symlink(path.parent().unwrap(), draft(2)).unwrap();
    fs::hard_link(&linked, draft(3)).unwrap();
    fs::create_dir(draft(4)).unwrap();
    let image = link(&small());
    write(&path, &image).unwrap();
    assert!(fs::symlink_metadata(&path).unwrap().is_file() && fs::read(&path).unwrap() == image.bytes());
    assert_eq!((fs::read(&victim).unwrap(), fs::read(&linked).unwrap()), (b"precious".to_vec(), b"precious".to_vec()));
    let left = [".program.0.rok-draft", ".program.1.rok-draft", ".program.2.rok-draft", ".program.4.rok-draft"];
    assert_eq!(files(&path), [&left[..], &["linked", "program", "victim"]].concat());
}

#[test]
fn writers_of_one_output_at_once_never_leave_a_broken_file() {
    let path = folder("at_once").join("program");
    let images: Vec<Image> = (0..6).map(|i| link(&Program { message: "x".repeat(i * 5000), ..small() })).collect();
    write(&path, &images[0]).unwrap();
    std::thread::scope(|scope| {
        for image in &images {
            scope.spawn(|| (0..50).for_each(|_| write(&path, image).unwrap()));
        }
        for _ in 0..200 {
            let now = fs::read(&path).unwrap();
            assert!(images.iter().any(|image| image.bytes() == now));
        }
    });
    assert_eq!(files(&path), ["program"]);
}

/// Runs the file, and asks `codesign` about it.
fn run_signed(path: &Path) -> (Vec<u8>, i32) {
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
        random_patch(&mut rng, &mut p, &mut image);
        write(&path, &image).unwrap();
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
    patch_function(&mut image, &p, 0).unwrap();
    write(&path, &image).unwrap();
    assert_eq!(run_signed(&path), p.expected());
    assert!(running.try_wait().unwrap().is_none(), "the old program still runs");
    pipe.read_to_end(&mut out).unwrap();
    assert_eq!((out, running.wait().unwrap().code()), (old.0, Some(old.1)));
}

const HELLO: &str = "Hello, world!\n";

fn hello(text: &str) -> Image {
    let (artifacts, entry) = Program::print(text);
    link_all(&artifacts, &options(entry)).unwrap()
}

#[test]
fn hello_world_prints_a_string_from_read_only_data() {
    for text in [HELLO, "", "\0", "Grüße, 世界\n", &"long ".repeat(5000)] {
        let image = hello(text);
        image.verify().unwrap();
        assert_eq!(emulator::run(image.bytes()), (text.as_bytes().to_vec(), 0));
    }
}

#[test]
#[cfg_attr(not(all(target_os = "macos", target_arch = "aarch64")), ignore = "needs macOS on Apple silicon: it runs the linked file")]
fn hello_world_prints_on_macos() {
    let path = folder("hello").join("hello");
    for text in [HELLO, "", "Grüße, 世界\n"] {
        write(&path, &hello(text)).unwrap();
        assert_eq!(run_signed(&path), (text.as_bytes().to_vec(), 0));
    }
}

#[test]
fn regression_an_address_inside_a_function_is_refused_and_inside_data_is_not() {
    // A function that moves leaves a branch and zeros behind, so `f + 16` was no longer its code.
    // adrp x9; ldr x9, [x9]; add x0, x0, x9
    let code = framed(&[0x9000_0009, 0xf940_0129, 0x8b09_0000]);
    let p = small();
    let make = |a: &mut Artifacts, name: &str, addend| {
        let (symbol, target) = (a.intern(&function_name(0), Origin::Rok).unwrap(), a.intern(name, Origin::Rok).unwrap());
        let reloc = |(offset, kind)| Reloc { offset, kind, target, addend };
        let relocs = [(BODY, RelocKind::Page), (BODY + 4, RelocKind::PageOffset)].map(reloc);
        a.push(Artifact { relocs: &relocs, ..plain(symbol, &code) }).unwrap()
    };
    let full = |name: &str, addend| {
        let (mut artifacts, entry) = p.build();
        let mut ids: Vec<ArtifactId> = artifacts.ids().collect();
        // Instead of the program's own function 0, which comes after `main` and the panic function.
        ids[2] = make(&mut artifacts, name, addend);
        Image::link(&[&artifacts], &ids, &options(entry)).map(|(image, _)| image)
    };
    let mut image = link(&p);
    let before = image.bytes().to_vec();
    let refused = |e: &LinkError| matches!(e, LinkError::Relocation { offset: BODY, .. });
    for (name, addend) in [(function_name(1), 8), (function_name(0), 8), (function_name(1), -4)] {
        assert!(refused(&full(&name, addend).map(|_| ()).unwrap_err()), "{name} {addend}");
        let e = patch(&mut image, |a| make(a, &name, addend)).unwrap_err();
        assert!(matches!(&e, PatchError::Link(e) if refused(e)), "{e}");
        assert!(image.bytes() == before);
    }
    // The second constant is 16 bytes after the first.
    let adds = |i| Program { functions: vec![vec![Step::Load(i)], p.functions[1].clone()], ..p.clone() };
    for (name, addend, i) in [(data_name(0), 0, 0), (data_name(0), 16, 1), (data_name(1), -16, 0)] {
        check(&full(&name, addend).unwrap(), &adds(i));
        patch(&mut image, |a| make(a, &name, addend)).unwrap();
        check(&image, &adds(i));
    }
}

#[test]
fn a_patch_of_several_functions_applies_all_of_them_or_none() {
    let mut rng = Rng(6);
    let mut p = Program::random(&mut rng, 30, 20);
    let mut image = link(&p);
    for i in [9, 17, 29] {
        p.functions[i] = Program::random_function(&mut rng, i, 60);
    }
    p.functions[3] = vec![Step::Add(1); 90];
    p.data[2] = 77;
    let mut edit = Artifacts::new(TARGET);
    let mut ids: Vec<_> = [3, 9, 17, 29].iter().map(|i| p.function(&mut edit, *i)).collect();
    ids.push(p.constant(&mut edit, 2));

    // With one more that can't be: a new function, one too large, and one that is there twice.
    let (before, room) = (image.bytes().to_vec(), image.spare());
    let mut more = p.clone();
    more.functions.push(vec![Step::Call(3)]);
    let new = more.function(&mut edit, 30);
    more.functions[8] = vec![Step::Add(1); 20_000];
    let large = more.function(&mut edit, 8);
    for (last, why) in [
        (new, PatchError::Relink(Relink::NewSymbol(function_name(30)))),
        (large, PatchError::Relink(Relink::NoRoom)),
        (ids[0], PatchError::Link(LinkError::Duplicate(function_name(3)))),
    ] {
        let with: Vec<_> = ids.iter().copied().chain([last]).collect();
        assert_eq!(image.patch(&[&edit], &with).unwrap_err(), why);
        assert!(image.bytes() == before && image.spare() == room);
    }
    let mut other = Artifacts::new(Target { sdk: Version { major: 16, minor: 0, patch: 0 }, ..TARGET });
    let id = p.function(&mut other, 3);
    assert_eq!(image.patch(&[&other], &[id]).unwrap_err(), PatchError::Relink(Relink::OtherTarget));

    assert!(image.patch(&[&edit], &ids).unwrap().moved >= 1);
    check(&image, &p);
    // The order doesn't matter to what the program does, and no artifact at all changes nothing.
    let mut backwards = Image::parse(&TARGET, before).unwrap();
    ids.reverse();
    backwards.patch(&[&edit], &ids).unwrap();
    check(&backwards, &p);
    let patched = image.bytes().to_vec();
    image.patch(&[&edit], &[]).unwrap();
    assert!(image.bytes() == patched);
}

/// Where a symbol is in the file now.
fn at(image: &Image, name: &str) -> usize {
    emulator::symbols(image.bytes()).into_iter().find(|s| s.name == name).unwrap().at.unwrap()
}

#[test]
fn what_is_left_of_a_longer_function_is_zeros() {
    let mut p = small();
    p.functions[0] = vec![Step::Add(0x1234); 30];
    let mut image = link(&p);
    let home = at(&image, &function_name(0));
    // Function 1 is the next one.
    let end = at(&image, &function_name(1));

    p.functions[0] = vec![Step::Add(1)];
    let mut one = Artifacts::new(TARGET);
    let id = p.function(&mut one, 0);
    let new = one.get(id).unwrap().bytes;
    image.patch(&[&one], &[id]).unwrap();
    let (code, rest) = image.bytes()[home..end].split_at(new.len());
    assert!(code == new && rest.len() > 200 && rest.iter().all(|b| *b == 0));

    // When it moves, its home is one branch and zeros.
    p.functions[0] = vec![Step::Add(1); 90];
    patch_function(&mut image, &p, 0).unwrap();
    assert_ne!(at(&image, &function_name(0)), home);
    let (branch, rest) = image.bytes()[home..end].split_at(4);
    assert!(branch[3] >> 2 == 0b00_0101 && rest.iter().all(|b| *b == 0));
    check(&image, &p);
}

fn link_ids(stores: &[&Artifacts], ids: &[ArtifactId], entry: SymbolId) -> Image {
    Image::link(stores, ids, &options(entry)).unwrap().0
}

#[test]
fn a_link_after_edits_gives_the_bytes_of_a_first_link() {
    let mut rng = Rng(8);
    let mut p = Program::random(&mut rng, 40, 20);
    let (mut store, entry) = p.build();
    let mut ids: Vec<ArtifactId> = store.ids().collect();
    // The new code of an edit may also stay in a store of its own.
    let mut edits: Vec<Artifacts> = Vec::new();
    // Function `i` is number `i + 2`, after `main` and the panic function.
    for round in 0..60 {
        // One body changes, and names come up that nothing uses in the end.
        let i = rng.below(40);
        p.functions[i] = Program::random_function(&mut rng, i, 30);
        store.intern(&format!("closure{round}"), Origin::Rok).unwrap();
        store.intern(&format!("_unused{round}"), Origin::System).unwrap();
        if round % 2 == 0 {
            let mut edit = Artifacts::new(TARGET);
            ids[i + 2] = p.function(&mut edit, i);
            edits.push(edit);
        } else {
            ids[i + 2] = p.function(&mut store, i);
        }
        let stores: Vec<&Artifacts> = [&store].into_iter().chain(&edits).collect();
        assert!(link_ids(&stores, &ids, entry).bytes() == link(&p).bytes(), "round {round}");
    }
    // A function is added, which `main` calls instead of the last; then the edit is taken back.
    let (before, before_ids) = (p.clone(), ids.clone());
    p.functions.push(vec![Step::Call(4)]);
    let mut edit = Artifacts::new(TARGET);
    ids.insert(42, p.function(&mut edit, 40));
    let (fresh, _) = p.build();
    ids[0] = fresh.ids().next().unwrap();
    let stores: Vec<&Artifacts> = [&store, &edit, &fresh].into_iter().chain(&edits).collect();
    assert!(link_ids(&stores, &ids, entry).bytes() == link(&p).bytes());
    assert!(link_ids(&stores, &before_ids, entry).bytes() == link(&before).bytes());
}

#[test]
fn a_replaced_body_links_to_the_bytes_of_a_first_link() {
    let mut p = small();
    let (mut store, entry) = p.build();
    let ids: Vec<ArtifactId> = store.ids().collect();
    for i in 0..20 {
        p.functions[0] = vec![Step::Add(i); usize::from(i) + 1];
        let mut one = Artifacts::new(TARGET);
        let id = p.function(&mut one, 0);
        let new = one.get(id).unwrap();
        // It uses no other symbol than its own, which `store` has.
        let own = store.intern(&function_name(0), Origin::Rok).unwrap();
        let marks: Vec<_> = new.source_map.iter().map(|m| rok::artifact::SourceMark { of: own, ..*m }).collect();
        store.replace(ids[2], Artifact { symbol: own, source_map: &marks, ..new }).unwrap();
        assert!(link_ids(&[&store], &ids, entry).bytes() == link(&p).bytes());
    }
}

/// The program made by `parts` threads, each in a store of its own, and the ids of every `parts`th artifact of each, in the
/// definitions' order. The rest of a store is unused.
fn made_apart(p: &Program, parts: usize) -> (Vec<Artifacts>, Vec<ArtifactId>) {
    let (whole, _) = p.build();
    let stores: Vec<Artifacts> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..parts).map(|_| scope.spawn(|| p.build().0)).collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });
    let ids = (0..whole.len()).map(|i| stores[i % parts].ids().nth(i).unwrap()).collect();
    (stores, ids)
}

#[test]
fn any_number_of_stores_links_to_the_same_bytes() {
    let p = Program::random(&mut Rng(9), 100, 20);
    let whole = link(&p);
    for parts in [1, 2, 3, 8, 120] {
        let (stores, ids) = made_apart(&p, parts);
        for turn in [0, parts / 2] {
            // The stores' order means nothing, and any store's id of the entry does.
            let mut refs: Vec<&Artifacts> = stores.iter().collect();
            refs.rotate_left(turn);
            let mut entry = Artifacts::new(TARGET);
            let id = entry.intern(MAIN, Origin::Rok).unwrap();
            refs.push(&entry);
            assert!(link_ids(&refs, &ids, id).bytes() == whole.bytes(), "{parts} stores");
        }
    }
    // Stores with names in other orders and of nothing in the file.
    let mut stores: Vec<Artifacts> = (0..4).map(|_| Artifacts::new(TARGET)).collect();
    for (i, store) in stores.iter_mut().enumerate() {
        for k in 0..50 {
            store.intern(&function_name((k * (i + 3)) % 100), Origin::Rok).unwrap();
        }
        store.intern(&format!("nothing{i}"), Origin::Rok).unwrap();
    }
    let (all, entry) = p.build();
    let mut ids: Vec<ArtifactId> = all.ids().collect();
    for i in 0..100 {
        ids[i + 2] = p.function(&mut stores[i % 4], i);
    }
    let refs: Vec<&Artifacts> = stores.iter().chain([&all]).collect();
    assert!(link_ids(&refs, &ids, entry).bytes() == whole.bytes());

    // A patch takes several stores too.
    let mut q = p.clone();
    (q.functions[3], q.functions[90]) = (vec![Step::Add(1); 90], vec![Step::Load(2), Step::Call(3)]);
    let (mut a, mut b) = (Artifacts::new(TARGET), Artifacts::new(TARGET));
    let ids = [q.function(&mut a, 3), q.function(&mut b, 90)];
    let mut image = whole.clone();
    image.patch(&[&b, &a], &ids).unwrap();
    check(&image, &q);
    assert_eq!(image.patch(&[&b], &ids).unwrap_err(), PatchError::Link(LinkError::NoArtifact));
}

#[test]
fn equal_constants_of_several_stores_are_in_the_file_once() {
    // `main` and two others print one string each, two of them the same.
    let print = |a: &mut Artifacts, name: &str, text: &str, next: Option<&str>| {
        let (string, constant) = a.constant(text.as_bytes(), 1).unwrap();
        let symbol = a.intern(name, Origin::Rok).unwrap();
        let write = a.intern("_write", Origin::System).unwrap();
        let mut relocs = vec![(2, RelocKind::Page, string), (3, RelocKind::PageOffset, string), (5, RelocKind::Call, write)];
        // mov x0, #1; nop; adrp x1; add x1, x1; mov x2, #length; bl _write; then a call, or `exit(0)`.
        let mut body = vec![0xd280_0020, NOP, 0x9000_0001, 0x9100_0021, 0xd280_0002 | u32::try_from(text.len()).unwrap() << 5, BL];
        let (last, origin) = next.map_or(("_exit", Origin::System), |next| (next, Origin::Rok));
        body.extend([0xd280_0000, BL]);
        relocs.push((7, RelocKind::Call, a.intern(last, origin).unwrap()));
        let relocs: Vec<Reloc> = relocs.iter().map(|&(i, kind, target)| Reloc { offset: BODY + 4 * i, kind, target, addend: 0 }).collect();
        [a.push(Artifact { relocs: &relocs, ..plain(symbol, &framed(&body)) }).unwrap(), constant]
    };
    let all = |stores: &mut [Artifacts]| {
        let last = stores.len() - 1;
        let main = print(&mut stores[0], MAIN, "same\n", Some("second"));
        let second = print(&mut stores[1.min(last)], "second", "other\n", Some("third"));
        [main, second, print(&mut stores[2.min(last)], "third", "same\n", None)].concat()
    };
    let mut images = Vec::new();
    for count in [1, 2, 3] {
        let mut stores: Vec<Artifacts> = (0..count).map(|_| Artifacts::new(TARGET)).collect();
        let ids = all(&mut stores);
        let entry = stores[0].intern(MAIN, Origin::Rok).unwrap();
        let mut image = link_ids(&stores.iter().collect::<Vec<_>>(), &ids, entry);
        image.verify().unwrap();
        assert_eq!(emulator::run(image.bytes()), (b"same\nother\nsame\n".to_vec(), 0));
        assert_eq!(image.bytes().windows(5).filter(|w| w == b"same\n").count(), 1);
        // And a patch with the constant twice.
        let before = image.bytes().to_vec();
        image.patch(&stores.iter().collect::<Vec<_>>(), &ids).unwrap();
        assert!(image.bytes() == before);
        images.push(before);
    }
    assert!(images.iter().all(|image| *image == images[0]));

    // Constants of one name that differ are an error, in a link and in a patch, and so is a function twice.
    let (whole, entry) = small().build();
    let (mut a, mut b) = (Artifacts::new(TARGET), Artifacts::new(TARGET));
    let two = [Program::bytes(&mut a, &data_name(0), &[1; 8]), Program::bytes(&mut b, &data_name(0), &[2; 8])];
    let ids: Vec<ArtifactId> = whole.ids().take(4).chain(two).collect();
    let twice = LinkError::Duplicate(data_name(0));
    assert_eq!(Image::link(&[&whole, &a, &b], &ids, &options(entry)).map(|_| ()).unwrap_err(), twice);
    assert_eq!(link(&small()).patch(&[&a, &b], &two).unwrap_err(), PatchError::Link(twice));
}

#[test]
fn a_name_that_is_the_systems_in_one_store_and_roks_in_another_is_an_error_if_both_are_used() {
    let (whole, entry) = small().build();
    let mut other = Artifacts::new(TARGET);
    let write = other.intern("_write", Origin::Rok).unwrap();
    let mut ids: Vec<ArtifactId> = whole.ids().collect();
    // Only a name: it changes nothing.
    assert!(link_ids(&[&whole, &other], &ids, entry).bytes() == link(&small()).bytes());
    assert!(link_ids(&[&other, &whole], &ids, entry).bytes() == link(&small()).bytes());
    ids.push(other.push(plain(write, &framed(&[]))).unwrap());
    for stores in [[&whole, &other], [&other, &whole]] {
        let e = Image::link(&stores, &ids, &options(entry)).map(|_| ()).unwrap_err();
        assert_eq!(e, LinkError::Duplicate("_write".to_string()));
    }
}

#[test]
fn frames_are_as_the_artifacts_say_at_every_instruction() {
    let function =
        |i: usize| [Step::Add(3), Step::Check].into_iter().chain(i.checked_sub(1).map(Step::Call)).chain([Step::Load(1)]).collect();
    let p = Program { functions: (0..40).map(function).collect(), ..small() };
    let (artifacts, _) = p.build();
    let image = link(&p);
    let functions: Vec<(u64, Artifact<'_>)> = artifacts
        .iter()
        .filter(|a| a.kind == ArtifactKind::Code)
        .map(|a| ((1 << 32) + at(&image, artifacts.name(a.symbol)) as u64, a))
        .collect();
    // For each function running: its start, and the registers it was entered with.
    let mut calls: Vec<(u64, [u64; 32])> = Vec::new();
    let mut seen = [0; 3];
    let out = emulator::watch(image.bytes(), |pc, cpu| {
        // An import's stub isn't one of the functions.
        let Some((start, a)) = functions.iter().find(|(start, a)| (*start..start + a.bytes.len() as u64).contains(&pc)) else { return };
        if pc == *start {
            calls.push((pc, cpu.x));
        }
        let (own, entered) = calls.last().unwrap();
        assert_eq!(own, start);
        let (offset, p) = (u32::try_from(pc - start).unwrap(), a.prologue.unwrap());
        let [fp, lr, sp] = [cpu.x[29], cpu.x[30], cpu.x[31]];
        let leaving = a.epilogues.iter().find(|e| (e.start..e.end).contains(&offset)).copied();
        if offset < p.frame_at || leaving.is_some() {
            assert_eq!((fp, lr), (entered[29], entered[30]));
            seen[0] += 1;
        } else {
            assert_eq!((cpu.load(fp), cpu.load(fp + 8), fp + 16), (entered[29], entered[30], entered[31]));
            assert_eq!((p.saved, cpu.load(fp - 8), cpu.load(fp - 16)), (1, entered[19], entered[20]));
            seen[1] += 1;
            if offset >= p.end {
                assert_eq!(sp, fp + 16 - u64::from(a.frame_size));
                seen[2] += 1;
            }
        }
        // The last instruction of an epilogue returns.
        if leaving.is_some_and(|e| offset + 4 == e.end) {
            calls.pop();
        }
    });
    assert_eq!(out, p.expected());
    assert!(seen.iter().all(|n| *n > 50), "{seen:?}");
}

#[test]
fn a_file_whose_places_overlap_or_whose_names_repeat_is_refused() {
    let mut p = small();
    let mut image = link(&p);
    p.functions = vec![vec![Step::Add(1); 50]; 2];
    for i in [0, 1] {
        assert_eq!(patch_function(&mut image, &p, i).unwrap().moved, 1);
    }
    let bytes = image.bytes();
    let rows = emulator::symbols(bytes);
    let number = |i| rows.iter().position(|s| s.name == function_name(i)).unwrap();
    let (first, second) = (rows[number(0)].row, rows[number(1)].row);
    // The table's entries are in the symbols' order, 16 bytes each after 24. The second half is the room.
    let table = bytes.windows(8).position(|w| w == b"rokLINK1").unwrap();
    let room = |i| table + 24 + 16 * number(i) + 8;
    let mut forged = bytes.to_vec();
    forged.copy_within(room(0)..room(0) + 8, room(1));
    forged.copy_within(first + 8..first + 16, second + 8);
    assert!(Image::parse(&TARGET, forged).is_err());

    let mut forged = bytes.to_vec();
    forged.copy_within(first..first + 4, second);
    let e = patch_function(&mut Image::parse(&TARGET, forged).unwrap(), &p, 0).unwrap_err();
    assert!(matches!(e, PatchError::Malformed(_)), "{e}");
}

#[test]
fn a_patch_refuses_an_alignment_past_a_page_and_a_place_out_of_reach() {
    let mut all = Artifacts::new(TARGET);
    let ret = framed(&[]);
    let [entry, f, g] = [MAIN, "f", "g"].map(|name| all.intern(name, Origin::Rok).unwrap());
    for symbol in [entry, f, g] {
        all.push(plain(symbol, &ret)).unwrap();
    }
    let mut image = link_all(&all, &Options { spare: 130 << 20, ..options(entry) }).unwrap();
    let mut patch = |name: &str, align, bytes: &[u8]| {
        let mut one = Artifacts::new(TARGET);
        let symbol = one.intern(name, Origin::Rok).unwrap();
        let id = one.push(Artifact { align, ..plain(symbol, bytes) }).unwrap();
        image.patch(&[&one], &[id])
    };
    let wide = patch("f", 0x1_0000, &ret).unwrap_err();
    assert_eq!(wide, PatchError::Link(LinkError::Alignment("f".to_string())));
    // `g` takes 129 MiB of the room, so a branch from `f`'s home can't reach what is left.
    let far = vec![0; 129 << 20];
    assert_eq!(patch("g", 4, &far).unwrap().moved, 1);
    assert_eq!(patch("f", 4, &[0; 32]).unwrap_err(), PatchError::Relink(Relink::TooFar("f".to_string())));
}
