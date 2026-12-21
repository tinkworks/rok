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
fn fmt_leaves_a_file_with_a_reserved_string_prefix_alone() {
    let text = "fn  f(){ g( f\"a {b}\" ) }";
    let d = dir("fmt-prefix", &[("bad.rok", text)]);
    let (code, out, err) = rok(&["fmt", d.to_str().unwrap()]);
    assert_eq!((code, out.as_str()), (Some(3), ""));
    assert!(err.contains("bad.rok:1:13: reserved string prefix\n"), "{err}");
    assert_eq!(std::fs::read_to_string(d.join("bad.rok")).unwrap(), text);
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

#[test]
fn fmt_places_each_error_by_line_and_column() {
    let d = dir("fmt-places", &[("bad.rok", "// é\nfn f() { é; }\nfn g() { let = 1; }\n")]);
    let file = d.join("bad.rok");
    let (code, _, stderr) = rok(&["fmt", file.to_str().unwrap()]);
    assert_eq!(code, Some(3));
    assert!(stderr.starts_with(&format!("{}:2:10: ", file.display())), "{stderr}");
    assert!(stderr.contains(&format!("{}:3:14: ", file.display())), "{stderr}");
}

/// `rok fmt dir | head -1`: every file is still formatted, and nothing panics.
#[test]
fn fmt_goes_on_when_its_output_is_closed() {
    let names: Vec<String> = (0..50).map(|i| format!("{i}.rok")).collect();
    let files: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), UNFORMATTED)).collect();
    let d = dir("fmt-pipe", &files);
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let out = Command::new(env!("CARGO_BIN_EXE_rok")).args(["fmt", d.to_str().unwrap()]).stdout(writer).output().unwrap();
    assert_eq!((out.status.code(), String::from_utf8_lossy(&out.stderr).as_ref()), (Some(0), ""));
    for n in &names {
        assert_eq!(std::fs::read_to_string(d.join(n)).unwrap(), FORMATTED);
    }
}

#[test]
fn replace_reports_an_edit_made_meanwhile_and_keeps_it() {
    let d = dir("replace-edit", &[("a.rok", "edited")]);
    let e = rok::files::replace(&d.join("a.rok"), UNFORMATTED, FORMATTED).unwrap_err();
    assert!(e.to_string().contains("changed while"), "{e}");
    assert_eq!(std::fs::read_to_string(d.join("a.rok")).unwrap(), "edited");
    assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1, "the temporary file is gone");
}

/// Another run was first: the file holds what this one would write.
#[test]
fn replace_is_done_if_the_file_holds_the_new_text() {
    let d = dir("replace-done", &[("a.rok", FORMATTED)]);
    rok::files::replace(&d.join("a.rok"), UNFORMATTED, FORMATTED).unwrap();
    assert_eq!(std::fs::read_to_string(d.join("a.rok")).unwrap(), FORMATTED);
    assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1, "the temporary file is gone");
}

#[test]
fn runs_at_once_on_one_file_all_succeed() {
    let d = dir("fmt-at-once", &[]);
    let file = d.join("a.rok");
    let formatted = vec![FORMATTED; 2000].join("\n");
    for _ in 0..10 {
        std::fs::write(&file, UNFORMATTED.repeat(2000)).unwrap();
        let runs: Vec<_> = (0..4)
            .map(|_| {
                let mut c = Command::new(env!("CARGO_BIN_EXE_rok"));
                c.arg("fmt").arg(&file).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped());
                c.spawn().unwrap()
            })
            .collect();
        for run in runs {
            let out = run.wait_with_output().unwrap();
            assert_eq!((out.status.code(), String::from_utf8_lossy(&out.stderr).as_ref()), (Some(0), ""));
        }
        assert_eq!(std::fs::read_to_string(&file).unwrap(), formatted);
    }
    assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1, "the temporary files are gone");
}

#[cfg(unix)]
mod unix {
    use std::fs::{self, Permissions};
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    use super::{FORMATTED, UNFORMATTED, dir, rok};

    #[test]
    fn fmt_formats_the_file_a_symlink_points_to() {
        let d = dir("fmt-symlink", &[("real/real.txt", UNFORMATTED)]);
        let link = d.join("link.rok");
        symlink("real/real.txt", &link).unwrap();
        assert_eq!(rok(&["fmt", link.to_str().unwrap()]).0, Some(0));
        assert_eq!(fs::read_link(&link).unwrap().to_str(), Some("real/real.txt"));
        assert_eq!(fs::read_to_string(d.join("real/real.txt")).unwrap(), FORMATTED);
        // In a directory it is skipped: the file is formatted where it is.
        fs::write(d.join("real/real.txt"), UNFORMATTED).unwrap();
        fs::write(d.join("a.rok"), FORMATTED).unwrap();
        assert_eq!(rok(&["fmt", "--check", d.to_str().unwrap()]), (Some(0), String::new(), String::new()));
    }

    #[test]
    fn fmt_keeps_permissions_and_refuses_a_read_only_file() {
        let d = dir("fmt-modes", &[("a.rok", UNFORMATTED)]);
        let file = d.join("a.rok");
        let path = file.to_str().unwrap();
        for mode in [0o600, 0o755, 0o640] {
            fs::write(&file, UNFORMATTED).unwrap();
            fs::set_permissions(&file, Permissions::from_mode(mode)).unwrap();
            assert_eq!(rok(&["fmt", path]).0, Some(0));
            assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o7777, mode);
            assert_eq!(fs::read_to_string(&file).unwrap(), FORMATTED);
        }
        fs::write(&file, UNFORMATTED).unwrap();
        fs::set_permissions(&file, Permissions::from_mode(0o444)).unwrap();
        let (code, stdout, stderr) = rok(&["fmt", path]);
        assert_eq!((code, stdout.as_str()), (Some(4), ""));
        assert!(stderr.contains("read-only"), "{stderr}");
        assert_eq!(fs::read_to_string(&file).unwrap(), UNFORMATTED);
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o7777, 0o444);
    }

    /// The names a temporary file would have are taken, one by a symlink: neither is touched.
    #[test]
    fn replace_never_writes_to_a_file_that_is_there() {
        let d = dir("replace-taken", &[("a.rok", UNFORMATTED), ("precious", "precious")]);
        let name = |n: u32| d.join(format!(".rok-fmt-{}-{n}.tmp", std::process::id()));
        fs::write(name(0), "taken").unwrap();
        symlink("precious", name(1)).unwrap();
        rok::files::replace(&d.join("a.rok"), UNFORMATTED, FORMATTED).unwrap();
        assert_eq!(fs::read_to_string(d.join("a.rok")).unwrap(), FORMATTED);
        assert!(!d.join("a.rok").is_symlink());
        assert_eq!(fs::read_to_string(name(0)).unwrap(), "taken");
        assert_eq!(fs::read_to_string(d.join("precious")).unwrap(), "precious");
        assert!(!name(2).exists(), "the temporary file is gone");
    }

    /// Only what a killed run left goes: this tool's names, on files, an hour old; and only where a file
    /// was written.
    #[test]
    fn fmt_removes_the_temporary_files_of_killed_runs() {
        let (old, new, other) = (".rok-fmt-1-0.tmp", ".rok-fmt-1-1.tmp", ".rok-fmt-mine.tmp");
        let texts = [("a.rok", UNFORMATTED), (old, "x"), (new, "x"), (other, "x"), (".rok-fmt-1-2.tmp/x", "x"), ("sub/b.rok", FORMATTED)];
        let d = dir("fmt-leftovers", &texts);
        fs::write(d.join("sub").join(old), "x").unwrap();
        symlink("a.rok", d.join(".rok-fmt-1-3.tmp")).unwrap();
        let long_ago = std::time::SystemTime::now() - std::time::Duration::from_hours(2);
        for name in [old, other, ".rok-fmt-1-2.tmp", "sub/.rok-fmt-1-0.tmp"] {
            fs::File::open(d.join(name)).unwrap().set_modified(long_ago).unwrap();
        }
        let path = d.to_str().unwrap();
        assert_eq!(rok(&["fmt", "--check", path]).0, Some(1));
        assert!(d.join(old).exists(), "--check changes nothing");
        assert_eq!(rok(&["fmt", path]).0, Some(0));
        assert!(!d.join(old).exists());
        for name in [new, other, ".rok-fmt-1-2.tmp/x", ".rok-fmt-1-3.tmp", "sub/.rok-fmt-1-0.tmp"] {
            assert!(fs::symlink_metadata(d.join(name)).is_ok(), "{name} is gone");
        }
    }

    #[test]
    fn fmt_goes_on_past_a_directory_it_cannot_read() {
        let d = dir("fmt-unreadable", &[("a/x.rok", UNFORMATTED), ("b/y.rok", UNFORMATTED)]);
        let locked = d.join("a");
        fs::set_permissions(&locked, Permissions::from_mode(0o000)).unwrap();
        // Root reads it all the same.
        let root = fs::read_dir(&locked).is_ok();
        let (code, stdout, stderr) = rok(&["fmt", "--check", d.to_str().unwrap()]);
        fs::set_permissions(&locked, Permissions::from_mode(0o755)).unwrap();
        assert!(stdout.contains("y.rok"), "{stdout}");
        if !root {
            assert_eq!(code, Some(4));
            assert!(stderr.contains(&format!("{}: ", locked.display())), "{stderr}");
        }
    }
}

/// What CI runs: the repository's own rok files are formatted.
#[test]
fn the_repository_rok_files_are_formatted() {
    let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
    assert_eq!(rok(&["fmt", "--check", fixtures]), (Some(0), String::new(), String::new()));
}
