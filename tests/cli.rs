//! Runs the built binary the way CI does.

use std::process::Command;

#[test]
fn prints_its_version() {
    let out = Command::new(env!("CARGO_BIN_EXE_rok")).arg("--version").output().expect("run rok");
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), concat!("rok ", env!("CARGO_PKG_VERSION")));
}

fn rok(args: &[&str]) -> (Option<i32>, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_rok")).args(args).output().expect("run rok");
    (out.status.code(), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
}

/// A fresh directory under `CARGO_TARGET_TMPDIR` with these files.
fn dir(name: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    for (path, text) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

const FORMATTED: &str = "fn f() {}\n";
const UNFORMATTED: &str = "fn  f(){ }";

#[test]
fn fmt_check_lists_the_unformatted_files_and_changes_nothing() {
    let d = dir("fmt-check", &[("a.rok", FORMATTED), ("sub/b.rok", UNFORMATTED), ("c.txt", UNFORMATTED), (".hidden/d.rok", UNFORMATTED)]);
    let (code, stdout, _) = rok(&["fmt", "--check", d.to_str().unwrap()]);
    assert_eq!(code, Some(1));
    assert_eq!(stdout, format!("{}\n", d.join("sub/b.rok").display()));
    assert_eq!(std::fs::read_to_string(d.join("sub/b.rok")).unwrap(), UNFORMATTED);
}

#[test]
fn fmt_rewrites_and_lists_what_it_changed() {
    let d = dir("fmt-write", &[("a.rok", FORMATTED), ("b.rok", UNFORMATTED)]);
    let path = d.to_str().unwrap();
    let (code, stdout, _) = rok(&["fmt", path]);
    assert_eq!((code, stdout), (Some(0), format!("{}\n", d.join("b.rok").display())));
    assert_eq!(std::fs::read_to_string(d.join("b.rok")).unwrap(), FORMATTED);
    assert_eq!(rok(&["fmt", path]), (Some(0), String::new(), String::new()));
    assert_eq!(rok(&["fmt", "--check", path]).0, Some(0));
    // A named file is formatted whatever its extension.
    let other = d.join("c.txt");
    std::fs::write(&other, UNFORMATTED).unwrap();
    assert_eq!(rok(&["fmt", other.to_str().unwrap()]).0, Some(0));
    assert_eq!(std::fs::read_to_string(&other).unwrap(), FORMATTED);
}

#[test]
fn fmt_leaves_a_file_with_syntax_errors_alone() {
    let d = dir("fmt-errors", &[("bad.rok", "fn f( {\n"), ("ok.rok", UNFORMATTED)]);
    let (code, _, stderr) = rok(&["fmt", d.to_str().unwrap()]);
    assert_eq!(code, Some(3));
    assert!(stderr.contains(&format!("{}:1:", d.join("bad.rok").display())), "{stderr}");
    assert_eq!(std::fs::read_to_string(d.join("bad.rok")).unwrap(), "fn f( {\n");
    assert_eq!(std::fs::read_to_string(d.join("ok.rok")).unwrap(), FORMATTED);
}

#[test]
fn fmt_without_input_is_an_error() {
    let d = dir("fmt-empty", &[("notes.txt", "")]);
    assert_eq!(rok(&["fmt", d.to_str().unwrap()]).0, Some(4));
    assert_eq!(rok(&["fmt", d.join("missing.rok").to_str().unwrap()]).0, Some(4));
    std::fs::write(d.join("latin1.rok"), b"fn \xe9() {}").unwrap();
    assert_eq!(rok(&["fmt", d.to_str().unwrap()]).0, Some(4));
    assert_eq!(rok(&["fmt"]).0, Some(2));
}

/// What CI runs: the repository's own rok files are formatted.
#[test]
fn the_repository_rok_files_are_formatted() {
    let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
    assert_eq!(rok(&["fmt", "--check", fixtures]), (Some(0), String::new(), String::new()));
}
