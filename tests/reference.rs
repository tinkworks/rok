//! docs/reference/ and llms.txt are what the compiler makes of itself today (src/explain/reference.rs), and `rok check` says of
//! the examples what their pages do.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use rok::cli::json::{Json, parse};
use rok::explain::{all, generate};

#[test]
fn the_generated_files_are_up_to_date() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let new = Path::new(env!("CARGO_TARGET_TMPDIR")).join("reference");
    let mut stale = Vec::new();
    for file in generate() {
        // Written always, so that the command below works for all of them.
        let path = new.join(file.path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, &file.text).unwrap();
        if fs::read_to_string(root.join(file.path)).ok().as_ref() != Some(&file.text) {
            stale.push(file.path);
        }
    }
    assert!(stale.is_empty(), "stale: {}. To update:\n\n    cp -R '{}/.' '{}'\n", stale.join(", "), new.display(), root.display());
    // And no file that is no longer made.
    let made = generate().iter().filter(|f| f.path.starts_with("docs/reference/")).count();
    assert_eq!(fs::read_dir(root.join("docs/reference")).unwrap().count(), made);
}

/// Every link to a file leads to one.
#[test]
fn links_lead_somewhere() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for file in generate() {
        let dir = root.join(file.path).parent().unwrap().to_path_buf();
        let links: Vec<_> = file.text.split("](").skip(1).filter_map(|l| l.split_once(')')).map(|(to, _)| to).collect();
        assert_ne!(links, [] as [&str; 0], "{}", file.path);
        for link in links {
            assert!(dir.join(link).is_file(), "{}: {link}", file.path);
        }
    }
}

/// A fresh directory for a test's files.
fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// The codes of what `rok check` finds in a program of one file, each once, and what it says.
fn checked(path: &Path, text: &[u8]) -> (Vec<String>, String) {
    fs::write(path, text).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_rok")).args(["check", "--json"]).arg(path).output().expect("run rok");
    let said = String::from_utf8(out.stdout).unwrap();
    let answer = parse(&said).unwrap();
    let found = answer.get("diagnostics").and_then(Json::as_array).unwrap_or_else(|| panic!("no diagnostics in {said}"));
    let mut codes: Vec<_> = found.iter().map(|d| d.get("code").and_then(Json::as_str).unwrap_or("no code").to_string()).collect();
    codes.dedup();
    assert_eq!(out.status.success(), codes.is_empty(), "{said}");
    (codes, said)
}

#[test]
fn a_wrong_example_has_its_error_and_no_other_and_a_right_one_has_none() {
    let dir = scratch("examples");
    let mut bad = Vec::new();
    for e in all() {
        let (Some(wrong), Some(right)) = (e.wrong(), e.right()) else { continue };
        // The right way to write these is read and not checked yet. Once `when` is, this list goes.
        let unbuilt = if ["R0042", "R0043", "R0044"].contains(&e.code) { vec!["R0060"] } else { vec![] };
        for (kind, text, expected) in [("wrong", wrong, vec![e.code]), ("right", right.into_bytes(), unbuilt)] {
            let (codes, said) = checked(&dir.join(format!("{}-{kind}.rok", e.code)), &text);
            if codes != expected {
                bad.push(format!("the {kind} example of {} has {codes:?}: {said}", e.code));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn the_programs_in_llms_txt_have_no_error() {
    let dir = scratch("llms");
    let text = generate().into_iter().find(|f| f.path == "llms.txt").unwrap().text;
    let programs: Vec<_> = text.split("```rok\n").skip(1).filter_map(|p| p.split_once("```")).collect();
    assert_ne!(programs, []);
    for (n, (program, _)) in programs.into_iter().enumerate() {
        let (codes, said) = checked(&dir.join(format!("{n}.rok")), program.as_bytes());
        assert!(codes.is_empty(), "{said}");
    }
}

/// llms.txt is there to be pasted into a prompt. At 9,425 bytes it was 2,858 tokens of `cl100k_base`
/// and 2,833 of `o200k_base` (js-tiktoken 1.0.21, 2026-12-22), so this is about 3,000.
#[test]
fn llms_txt_stays_small() {
    let text = generate().into_iter().find(|f| f.path == "llms.txt").unwrap().text;
    assert!(text.len() <= 10_000, "{} bytes", text.len());
}
