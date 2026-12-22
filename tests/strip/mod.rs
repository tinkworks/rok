//! Apple's `strip` on linked files: the order that it asks for, checked on any host, and on a Mac the tool itself.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use rok::artifact::{Artifact, ArtifactId, Artifacts, Origin, Reloc, RelocKind};
use rok::cli::program as compiler;
use rok::link::{Entitlement, Entitlements, Image, Options, System, write};

use crate::imports::{CORE_FOUNDATION, LIB_SYSTEM, data, function, printing, system};
use crate::program::{MAIN, Program, Rng, movz};
use crate::{BL, BODY, TARGET, check, folder, framed, link_with, macho, options, plain, random_patch, run_signed};

/// Functions that every macOS has, with names of many lengths.
const FUNCTIONS: [&str; 14] = [
    "_abs",
    "_atoi",
    "_close",
    "_getenv",
    "_getpid",
    "_isatty",
    "_malloc",
    "_mmap",
    "_puts",
    "_read",
    "_strlen",
    "_strncmp",
    "_sysconf",
    "_gettimeofday",
];

/// Variables that every macOS has.
const VARIABLES: [&str; 5] = ["___stderrp", "___stdinp", "___stdoutp", "_mach_task_self_", "_optind"];

/// A random program that uses a random part of `FUNCTIONS` and `VARIABLES`, in a function that never runs, and a library now and
/// then. Its identifier and spare room are random too: all that the sizes of the last segment's parts depend on.
fn random(rng: &mut Rng) -> (Program, Image) {
    let functions = 1 + rng.below(30);
    let p = Program::random(rng, functions, 12);
    let (mut all, entry) = p.build();
    let mut targets = Vec::new();
    for name in FUNCTIONS {
        if rng.below(3) == 0 {
            targets.push(all.intern(name, Origin::System).unwrap());
        }
    }
    if rng.below(4) == 0 {
        targets.push(all.import(CORE_FOUNDATION, "_CFRelease").unwrap());
    }
    let mut uses: Vec<_> = targets.into_iter().map(|target| (BL, RelocKind::Call, target)).collect();
    for name in VARIABLES {
        if rng.below(3) == 0 {
            // adrp x0; ldr x0, [x0]
            let target = all.intern(name, Origin::System).unwrap();
            uses.extend([(0x9000_0000, RelocKind::PointerPage, target), (0xf940_0000, RelocKind::PointerPageOffset, target)]);
        }
    }
    let relocs: Vec<Reloc> =
        (0u32..).zip(&uses).map(|(i, &(_, kind, target))| Reloc { offset: BODY + 4 * i, kind, target, addend: 0 }).collect();
    let caller = all.intern(&"u".repeat(1 + rng.below(20)), Origin::Rok).unwrap();
    let code: Vec<u32> = uses.iter().map(|u| u.0).collect();
    all.push(Artifact { relocs: &relocs, ..plain(caller, &framed(&code)) }).unwrap();
    let ids: Vec<ArtifactId> = all.ids().collect();
    let identifier = "x".repeat(1 + rng.below(40));
    let spare = u32::try_from(rng.below(40_000)).unwrap();
    let system = system(&[(CORE_FOUNDATION, vec![function("_CFRelease")]), (LIB_SYSTEM, VARIABLES.map(data).to_vec())]);
    let options = Options { identifier: &identifier, spare, ..options(entry) };
    (p, Image::link_with(&[&all], &ids, &options, &system).unwrap().0)
}

/// Whether it imports an odd number of variables, once the parts of its last segment are where they should be. A variable has one
/// indirect symbol of 4 bytes and a function has two, so the names then start 4 bytes past a multiple of 8.
fn has_odd_variables(image: &Image) -> bool {
    match macho::check_last_segment(image.bytes()) % 8 {
        0 => false,
        4 => true,
        n => panic!("the names start {n} bytes past a multiple of 8"),
    }
}

#[test]
fn the_last_segments_parts_are_where_strip_looks_for_them() {
    let mut rng = Rng(157);
    let mut odd = 0;
    for _ in 0..500 {
        odd += usize::from(has_odd_variables(&random(&mut rng).1));
    }
    assert!((150..350).contains(&odd), "{odd} of 500 with an odd number of variables");
    let (p, image) = random(&mut rng);
    check(&image, &p);
}

/// Runs a tool, which must be content and say nothing on stderr, and gives what it prints.
fn tool(name: &str, args: &[&str], path: &Path) -> String {
    let out = Command::new(name).args(args).arg(path).output().unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success() && said.is_empty(), "{name} {args:?}: {said}");
    String::from_utf8(out.stdout).unwrap()
}

/// `strip`'s options that rok's programs are tried with.
const WAYS: [&[&str]; 3] = [&[], &["-x"], &["-S"]];

/// Strips a copy of the image with these options, and gives its path, once it ran as the program should and `codesign` took it.
fn stripped(folder: &Path, image: &Image, args: &[&str], p: &Program) -> PathBuf {
    stripped_as(folder, image, args, &p.expected())
}

/// The same for what a program prints, and its exit code.
fn stripped_as(folder: &Path, image: &Image, args: &[&str], expected: &(Vec<u8>, i32)) -> PathBuf {
    let path = folder.join("program");
    write(&path, image).unwrap();
    let out = folder.join("stripped");
    let _ = fs::remove_file(&out);
    tool("strip", &[args, &["-o", out.to_str().unwrap()]].concat(), &path);
    assert_eq!(run_signed(&out), *expected);
    out
}

#[test]
#[cfg_attr(
    not(all(target_os = "macos", target_arch = "aarch64")),
    ignore = "needs macOS on Apple silicon: it asks strip and runs the file"
)]
fn strip_takes_random_programs_and_they_still_run_on_macos() {
    let folder = folder("strip_random");
    let mut rng = Rng(158);
    let mut odd = [0; 3];
    for i in 0..30 {
        let (p, image) = random(&mut rng);
        odd[i % 3] += usize::from(has_odd_variables(&image));
        stripped(&folder, &image, WAYS[i % 3], &p);
    }
    assert!(odd.iter().all(|&n| n > 1), "{odd:?} of 10 with an odd number of variables");
    // One without imports: `main` returns its first argument, how many there are.
    let mut all = Artifacts::new(TARGET);
    let main = all.intern(MAIN, Origin::Rok).unwrap();
    let id = all.push(plain(main, &framed(&[]))).unwrap();
    let image = Image::link(&[&all], &[id], &options(main)).unwrap().0;
    macho::check_last_segment(image.bytes());
    let (path, out) = (folder.join("program"), folder.join("stripped"));
    write(&path, &image).unwrap();
    tool("strip", &["-o", out.to_str().unwrap()], &path);
    assert_eq!(run_signed(&out), (vec![], 1));
}

/// What the compiler makes, not assembled by hand: two programs of `bench/compare`, and one with names that a system's may look
/// like, texts and an exit code.
#[test]
#[cfg_attr(
    not(all(target_os = "macos", target_arch = "aarch64")),
    ignore = "needs macOS on Apple silicon: it asks strip and runs the file"
)]
fn strip_takes_programs_made_from_rok_sources_and_they_still_run_on_macos() {
    const OWN: &str = "struct Pair { a: i64, b: i64 }
fn _write(p: Pair) -> i64 { print(\"\"); p.a + p.b }
fn start(xs: &[i64], i: i64) -> i64 { print(\"a longer text\"); xs[i] }
fn main() -> i64 { _write(Pair { a: 1, b: start(&[2, 5], 1) }) }
";
    let folder = folder("strip_sources");
    for (name, text, prints, code) in [
        ("hello", include_str!("../../bench/compare/programs/hello.rok"), "Hello, world!\n", 0),
        ("structs", include_str!("../../bench/compare/programs/structs.rok"), "606417\n", 0),
        ("own", OWN, "a longer text\n\n", 6),
    ] {
        let mut program = compiler::Program::new();
        program.add(Path::new("a.rok"), text.into());
        let view = program.view();
        assert_eq!(compiler::faults(view, true), [], "{name}");
        let image = compiler::link(view, name).unwrap();
        macho::check_last_segment(image.bytes());
        for args in WAYS {
            stripped_as(&folder, &image, args, &(prints.into(), code));
        }
    }
}

#[test]
#[cfg_attr(
    not(all(target_os = "macos", target_arch = "aarch64")),
    ignore = "needs macOS on Apple silicon: it asks strip and runs the file"
)]
fn a_patched_program_can_be_stripped_and_then_not_patched_on_macos() {
    let folder = folder("strip_patched");
    let mut rng = Rng(159);
    let mut p = Program::random(&mut rng, 40, 20);
    let mut image = link_with(&p, |o| o.spare = 1 << 20);
    let mut moved = 0;
    while moved < 10 {
        moved += random_patch(&mut rng, &mut p, &mut image).moved;
    }
    // `main` was in the file as a name, and is gone. So a patch, which finds functions by name, must refuse the file.
    let has_main = |b: &[u8]| b.windows(MAIN.len() + 1).any(|w| w == [MAIN.as_bytes(), b"\0"].concat());
    assert!(has_main(image.bytes()));
    for args in [&[][..], &["-x"]] {
        let bytes = fs::read(stripped(&folder, &image, args, &p)).unwrap();
        assert!(!has_main(&bytes) && bytes.len() < image.bytes().len());
        assert!(Image::parse(&TARGET, bytes).is_err());
    }
}

#[test]
#[cfg_attr(
    not(all(target_os = "macos", target_arch = "aarch64")),
    ignore = "needs macOS on Apple silicon: it asks strip and runs the file"
)]
fn a_program_with_entitlements_needs_a_new_signature_after_strip_on_macos() {
    let folder = folder("strip_entitled");
    let (path, out) = (folder.join("program"), folder.join("stripped"));
    let mut entitlements = Entitlements::default();
    entitlements.add("com.apple.security.cs.allow-jit", Entitlement::Bool(true)).unwrap();
    let system = System { entitlements, ..System::default() };
    write(&path, &printing(&system, |_, c| c.word(movz(0, 7)))).unwrap();
    // `strip` signs anew only what a linker signed, and else warns.
    let done = Command::new("strip").arg("-o").args([&out, &path]).output().unwrap();
    assert!(done.status.success() && String::from_utf8_lossy(&done.stderr).contains("will invalidate the code signature"), "{done:?}");
    let verify = Command::new("codesign").arg("--verify").arg(&out).output().unwrap();
    assert!(!verify.status.success(), "`strip` signs such a program now: say so in docs/link.md");
    let sign = Command::new("codesign").args(["--force", "--sign", "-", "--preserve-metadata=entitlements"]).arg(&out).output().unwrap();
    assert!(sign.status.success(), "{}", String::from_utf8_lossy(&sign.stderr));
    assert_eq!(run_signed(&out), (b"7".to_vec(), 0));
    let kept = Command::new("codesign").args(["-d", "--entitlements", "-"]).arg(&out).output().unwrap();
    assert!(String::from_utf8_lossy(&kept.stdout).contains("com.apple.security.cs.allow-jit"), "{kept:?}");
}

#[test]
#[cfg_attr(
    not(all(target_os = "macos", target_arch = "aarch64")),
    ignore = "needs macOS on Apple silicon: it asks Apple's tools and runs the file"
)]
fn apples_other_tools_take_the_file_on_macos() {
    let folder = folder("strip_others");
    let path = folder.join("program");
    let (p, image) = random(&mut Rng(160));
    write(&path, &image).unwrap();
    for (name, args) in [("nm", &["-m"][..]), ("otool", &["-l"]), ("otool", &["-tV"]), ("dyld_info", &["-fixups"]), ("lipo", &["-info"])] {
        assert!(!tool(name, args, &path).is_empty(), "{name}");
    }
    // A new path no longer than the old one, as there is no room after the load commands. It signs the file again.
    tool("install_name_tool", &["-change", "/usr/lib/libSystem.B.dylib", "/usr/lib/libSystem.dylib"], &path);
    assert_eq!(run_signed(&path), p.expected());
}
