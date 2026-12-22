//! Entitlements in the signature, against what `codesign` writes for the same ones.

use std::fs;
use std::process::Command;

use rok::artifact::{Artifacts, RelocKind};
use rok::link::{BadEntitlement, Entitlement, Entitlements, Image, System, write};
use sha2::{Digest as _, Sha256};

use crate::imports::{CORE_FOUNDATION, IS_ANY, SECURITY, digit, function, import, printing, system};
use crate::program::{Code, MAIN, movz};
use crate::{TARGET, emulator, folder, macho, patch, run_signed};

/// Lets a program make memory executable, and an ad-hoc signature may carry it. The test's program doesn't do it.
const ALLOW_JIT: &str = "com.apple.security.cs.allow-jit";

/// Every kind of value, in names that macOS doesn't know and so won't run, whoever signed them ad hoc; and the lengths where DER writes a length or a number another way.
fn every_kind() -> Entitlements {
    let mut all = Entitlements::default();
    let text = |s: &str| Entitlement::Text(s.to_string());
    let list = |of: &[&str]| Entitlement::List(of.iter().map(ToString::to_string).collect());
    for (name, value) in [
        ("com.example.text", text("a & b < c > \"d\" 'é'")),
        (ALLOW_JIT, Entitlement::Bool(true)),
        ("com.example.no", Entitlement::Bool(false)),
        ("com.example.list", list(&["one", "two & three"])),
        ("com.example.list.empty", list(&[])),
        ("com.example.text.empty", text("")),
        ("com.example.text.127", text(&"x".repeat(127))),
        ("com.example.text.128", text(&"x".repeat(128))),
        ("com.example.text.300", text(&"x".repeat(300))),
        ("Z", Entitlement::Bool(true)),
        ("a", Entitlement::Bool(true)),
    ] {
        all.add(name, value).unwrap();
    }
    for n in [0, 1, 127, 128, 255, 256, 65535, -1, -128, -129, 1 << 40, i64::MAX, i64::MIN] {
        all.add(&format!("com.example.number.{n}"), Entitlement::Integer(n)).unwrap();
    }
    all
}

/// A program that prints 1 if the system says that it has `ALLOW_JIT`, and otherwise 0.
fn asks_the_system(entitlements: Entitlements) -> Image {
    let system = system(&[
        (CORE_FOUNDATION, vec![function("_CFStringCreateWithCString")]),
        (SECURITY, vec![function("_SecTaskCreateFromSelf"), function("_SecTaskCopyValueForEntitlement")]),
    ]);
    let system = System { entitlements, ..system };
    let mut all = Artifacts::new(TARGET);
    let (name, constant) = all.constant(format!("{ALLOW_JIT}\0").as_bytes(), 1).unwrap();
    let body = |to: &mut Artifacts, c: &mut Code| {
        c.word(movz(0, 0));
        c.call(import(to, "_SecTaskCreateFromSelf"));
        c.words(&[0xaa00_03f3, movz(0, 0)]); // mov x19, x0
        c.reloc(0x9000_0001, RelocKind::Page, name); // adrp x1
        c.reloc(0x9100_0021, RelocKind::PageOffset, name); // add x1, x1
        c.words(&[movz(2, 0x100), 0x72a1_0002]); // movk w2, #0x800, lsl #16: UTF-8
        c.call(import(to, "_CFStringCreateWithCString"));
        c.words(&[0xaa00_03e1, 0xaa13_03e0, movz(2, 0)]); // mov x1, x0; mov x0, x19
        c.call(import(to, "_SecTaskCopyValueForEntitlement"));
        c.words(&IS_ANY);
    };
    let main = digit(&mut all, MAIN, body);
    let entry = all.get(main).unwrap().symbol;
    let image = Image::link_with(&[&all], &[main, constant], &crate::options(entry), &system).unwrap().0;
    image.verify().unwrap();
    image
}

fn allow_jit() -> Entitlements {
    let mut one = Entitlements::default();
    one.add(ALLOW_JIT, Entitlement::Bool(true)).unwrap();
    one
}

fn entitled(entitlements: Entitlements) -> Image {
    let system = System { entitlements, ..System::default() };
    printing(&system, |_, c| c.word(movz(0, 7)))
}

/// SHA-256 of the blobs that `codesign` of macOS 26.6.2 made of `every_kind`, as `plutil` writes it: the XML and the DER one.
/// `codesign_writes_the_same_blobs_and_slots_on_macos` says that it still does.
const CODESIGN: [&str; 2] = [
    "46b7e4c85aee2b920462859ec5680d4d806c43456fc3baddc1163d80f403692b",
    "06da78c2d1127fd0e0ac1a766f5fc4b28977e847b3d77a4bed7edd9efa04d065",
];

#[test]
fn both_forms_and_their_slots_are_those_that_codesign_writes() {
    let image = entitled(every_kind());
    let signature = macho::signature(image.bytes());
    assert_eq!(signature.blobs.iter().map(|(kind, _)| *kind).collect::<Vec<_>>(), [0, 2, 5, 7, 0x1_0000]);
    assert_eq!([2, 3].map(|i: usize| crate::sha256(&signature.blobs[i].1)), CODESIGN);
    for kind in 1..=7 {
        let blob = signature.blobs.iter().find(|(k, _)| *k as usize == kind);
        let hash = blob.map_or([0; 32], |(_, blob)| Sha256::digest(blob).into());
        assert_eq!(signature.special(kind), hash, "slot -{kind}");
    }
    assert_eq!(emulator::run(image.bytes()), (b"7".to_vec(), 0));
    // Without any, one blob and no slot, as before.
    let none = entitled(Entitlements::default());
    assert_eq!(macho::signature(none.bytes()).blobs.len(), 1);
}

#[test]
#[cfg_attr(not(all(target_os = "macos", target_arch = "aarch64")), ignore = "needs macOS on Apple silicon: it asks codesign")]
fn codesign_writes_the_same_blobs_and_slots_on_macos() {
    let folder = folder("codesign");
    let (path, plist) = (folder.join("program"), folder.join("entitlements.plist"));
    for entitlements in [every_kind(), allow_jit()] {
        let image = entitled(entitlements.clone());
        write(&path, &image).unwrap();
        fs::write(&plist, entitlements.xml()).unwrap();
        // `codesign` copies the XML it is given, so give it the system's own: through the binary form, which
        // keeps the values and nothing of how we wrote them.
        for form in ["binary1", "xml1"] {
            let out = Command::new("plutil").args(["-convert", form]).arg(&plist).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
        }
        // `-` is an ad-hoc signature: no identity and no keychain.
        let sign = ["--force", "--sign", "-", "--identifier", "test", "--pagesize", "4096", "--entitlements"];
        let out = Command::new("codesign").args(sign).args([&plist, &path]).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let theirs = macho::signature(&fs::read(&path).unwrap());
        let ours = macho::signature(image.bytes());
        // All but the pages' hashes: `codesign` leaves more room for the signature, which the first page says.
        assert_eq!(ours.blobs[1..], theirs.blobs[1..]);
        assert_eq!(ours.directory(), theirs.directory());
    }
}

#[test]
#[cfg_attr(not(all(target_os = "macos", target_arch = "aarch64")), ignore = "needs macOS on Apple silicon: it runs the linked file")]
fn the_system_gives_a_program_its_entitlements_on_macos() {
    let path = folder("entitled").join("program");
    for (entitlements, prints) in [(Entitlements::default(), b"0"), (allow_jit(), b"1")] {
        write(&path, &asks_the_system(entitlements)).unwrap();
        assert_eq!(run_signed(&path), (prints.to_vec(), 0));
    }
}

#[test]
fn a_patch_keeps_the_entitlements() {
    let mut image = entitled(every_kind());
    let before = macho::signature(image.bytes());
    patch(&mut image, |a| digit(a, MAIN, |_, c| c.word(movz(0, 8)))).unwrap();
    let image = Image::parse(&TARGET, image.bytes().to_vec()).unwrap();
    image.verify().unwrap();
    assert_eq!(emulator::run(image.bytes()), (b"8".to_vec(), 0));
    let after = macho::signature(image.bytes());
    assert!(after.blobs[1..] == before.blobs[1..] && after.directory() == before.directory());
}

#[test]
fn a_change_to_the_entitlements_is_seen() {
    let good = entitled(allow_jit()).bytes().to_vec();
    let start = macho::u32_at(&good, macho::command(&good, 0x1d) + 8) as usize;
    let directory = macho::signature(&good).blobs[0].1.len();
    // The super blob's 52 bytes, then the code directory's first words; and the blobs after it, each byte.
    for at in (start..start + 52 + 28).chain(start + 52 + directory..good.len()) {
        let mut bytes = good.clone();
        bytes[at] ^= 1;
        let seen = Image::parse(&TARGET, bytes).and_then(|image| image.verify());
        assert!(seen.is_err(), "byte {} of the signature", at - start);
    }
    for len in start..good.len() {
        assert!(Image::parse(&TARGET, good[..len].to_vec()).is_err());
    }
}

#[test]
fn an_entitlement_that_xml_cannot_hold_or_that_comes_twice_is_refused() {
    let mut all = allow_jit();
    let text = |s: &str| Entitlement::Text(s.to_string());
    for (name, value) in [
        ("", Entitlement::Bool(true)),
        ("a\0", Entitlement::Bool(true)),
        ("a", text("\u{1b}")),
        ("a", text("\u{fffe}")),
        ("a\u{ffff}", Entitlement::Bool(true)),
        ("a", Entitlement::List(vec!["b".to_string(), "\n".to_string()])),
        (ALLOW_JIT, Entitlement::Bool(false)),
    ] {
        assert_eq!(all.add(name, value), Err(BadEntitlement(name.to_string())));
    }
    assert_eq!(all, allow_jit());
}
