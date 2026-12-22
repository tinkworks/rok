//! Runs the built binary the way CI does.

use std::process::Command;

#[expect(dead_code, reason = "the linker's tests use the rest")]
mod emulator;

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

/// Whether `rok build` can make programs here.
const ON_A_MAC: bool = cfg!(all(target_os = "macos", target_arch = "aarch64"));
/// Release builds are made here (docs/cranelift.md).
const RELEASE_HERE: bool = cfg!(all(target_os = "linux", target_arch = "x86_64", feature = "cranelift"));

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
fn fmt_removes_a_byte_order_mark_and_check_lists_the_file() {
    let marked = format!("\u{FEFF}{FORMATTED}");
    let d = dir("fmt-mark", &[("a.rok", marked.as_str())]);
    let (path, file) = (d.to_str().unwrap(), d.join("a.rok"));
    let listed = format!("{}\n", file.display());
    assert_eq!(rok(&["fmt", "--check", path]), (Some(1), listed.clone(), String::new()));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), marked);
    assert_eq!(rok(&["fmt", path]), (Some(0), listed, String::new()));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), FORMATTED);
    assert_eq!(rok(&["fmt", "--check", path]).0, Some(0));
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
    let text = "fn  f(){ g( r\"a {b}\" ) }";
    let d = dir("fmt-prefix", &[("bad.rok", text)]);
    let (code, out, err) = rok(&["fmt", d.to_str().unwrap()]);
    assert_eq!((code, out.as_str()), (Some(3), ""));
    assert!(err.contains("bad.rok:1:13: error[R0011]: reserved string prefix\n"), "{err}");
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
    assert!(e.to_string().contains("changed after it was read"), "{e}");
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

/// Where `rok build` puts the program.
mod output {
    use std::fs;
    use std::path::{Path, PathBuf};

    use rok::cli::output::{BUILD_FOLDER, program};

    use super::dir;

    fn default(folder: &Path, path: &str) -> std::io::Result<PathBuf> {
        program(folder, &[path.into(), "other.rok".into()], None)
    }

    #[test]
    fn a_program_is_named_after_the_first_path_in_the_build_folder() {
        let d = dir("output-names", &[("src/hello.rok", ""), ("dir.d/a.rok", "")]);
        let build = d.join(BUILD_FOLDER);
        for (path, name) in
            [("src/hello.rok", "hello"), ("src", "src"), ("dir.d/", "dir.d"), (".", "output-names"), ("src/..", "output-names")]
        {
            assert_eq!(default(&d, path).unwrap(), build.join(name), "{path}");
        }
        assert_eq!(fs::read_to_string(build.join(".gitignore")).unwrap(), "*\n");
        assert_eq!(fs::read_dir(&build).unwrap().count(), 1, "only the .gitignore");
        // No program takes its place, and one that is there stays.
        fs::write(build.join(".gitignore"), "mine").unwrap();
        default(&d, "src").unwrap();
        assert!(default(&d, ".gitignore.rok").is_err());
        assert_eq!(fs::read_to_string(build.join(".gitignore")).unwrap(), "mine");
        // A folder rok didn't make may hold someone's files: git must go on seeing them.
        fs::remove_file(build.join(".gitignore")).unwrap();
        assert_eq!(default(&d, "src").unwrap(), build.join("src"));
        assert_eq!(fs::read_dir(&build).unwrap().count(), 0);
        assert!(default(&d, "/").is_err());
        assert!(program(&d, &[], None).is_err());
    }

    #[test]
    fn a_named_output_creates_no_build_folder() {
        let d = dir("output-named", &[("a.rok", "")]);
        assert_eq!(program(&d, &["a.rok".into()], Some(Path::new("bin/x"))).unwrap(), d.join("bin/x"));
        assert!(!d.join(BUILD_FOLDER).exists());
    }

    /// Without its extension each is a name of a folder, or none.
    #[test]
    fn a_path_that_gives_no_name_needs_one() {
        let d = dir("output-unnamed", &[]);
        for path in ["..rok", "...rok", ".gitignore.rok", ".GitIgnore.rok", "/"] {
            let e = default(&d, path).unwrap_err();
            assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput, "{path}");
            assert!(e.to_string().contains("--output"), "{path}: {e}");
        }
        assert!(!d.join(BUILD_FOLDER).exists());
        assert_eq!(default(&d, "....rok").unwrap(), d.join(BUILD_FOLDER).join("..."));
    }

    #[test]
    fn a_build_folder_that_is_a_file_is_an_error() {
        let d = dir("output-file", &[("a.rok", ""), (BUILD_FOLDER, "mine")]);
        assert!(default(&d, "a.rok").unwrap_err().to_string().contains("is a file"));
        assert_eq!(fs::read_to_string(d.join(BUILD_FOLDER)).unwrap(), "mine");
    }

    #[cfg(unix)]
    #[test]
    fn a_build_folder_that_is_a_symlink_is_not_followed() {
        let d = dir("output-symlink", &[("in/a.rok", ""), ("out/keep", "")]);
        let link = d.join("in").join(BUILD_FOLDER);
        for target in ["../out", "../missing", "."] {
            std::os::unix::fs::symlink(target, &link).unwrap();
            let e = default(&d.join("in"), "a.rok").unwrap_err();
            assert!(e.to_string().contains("is a symlink"), "{target}: {e}");
            assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
            fs::remove_file(&link).unwrap();
        }
        assert_eq!(fs::read_dir(d.join("out")).unwrap().count(), 1, "nothing was written there");
        assert!(!d.join("missing").exists());
    }
}

/// Two errors with a fix that is safe, one of which is only found once the other is gone.
const FIXABLE: &str = "fn f(n: u64) {\n    let i = 0; // why\n    while i < n {\n        i += 1;\n    }\n}\n";
const FIXED: &str = "fn f(n: u64) {\n    let mut i = 0u64; // why\n    while i < n {\n        i += 1;\n    }\n}\n";

/// `rok fix` and `rok explain`.
mod fixing {
    use std::collections::BTreeMap;
    use std::path::Path;

    use rok::cli::json::{Json, parse};
    use rok::cli::schema::validate;
    use rok::explain::explain;

    use super::{FIXABLE, FIXED, dir, rok};

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    fn json(args: &[&str]) -> Json {
        parse(rok(args).1.trim_end()).unwrap()
    }

    fn array<'a>(json: &'a Json, name: &str) -> &'a [Json] {
        json.get(name).and_then(Json::as_array).unwrap_or_else(|| panic!("no {name} in {json}"))
    }

    fn string<'a>(json: &'a Json, name: &str) -> &'a str {
        json.get(name).and_then(Json::as_str).unwrap_or_else(|| panic!("no {name} in {json}"))
    }

    #[test]
    fn it_fixes_a_folder_in_rounds_and_says_what_it_did() {
        let d = dir("fix-write", &[("a.rok", FIXABLE), ("sub/b.rok", "fn other() {}\n")]);
        let (folder, file) = (d.to_str().unwrap(), d.join("a.rok"));
        let name = file.display();
        let lines = |word: &str| format!("{name}:2:17: {word}[R0201]: write `0u64`\n{name}:2:9: {word}[R0301]: write `mut i`\n");
        assert_eq!(rok(&["fix", "--check", folder]), (Some(1), lines("fixable"), String::new()));
        let diff = format!(
            "--- {name}\n+++ {name}\n@@ -1,5 +1,5 @@\n fn f(n: u64) {{\n-    let i = 0; // why\n+    let mut i = 0u64; // why\n     while i < n {{\n         i += 1;\n     }}\n"
        );
        assert_eq!(rok(&["fix", "--diff", folder]), (Some(1), diff, String::new()));
        assert_eq!(read(&file), FIXABLE, "both change nothing");
        assert_eq!(rok(&["fix", folder]), (Some(0), lines("fixed"), String::new()));
        assert_eq!(read(&file), FIXED);
        assert_eq!(rok(&["fix", folder]), (Some(0), String::new(), String::new()));
        assert_eq!(rok(&["check", folder]).0, Some(0));
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 2, "no temporary file is left");
    }

    #[test]
    fn what_needs_a_person_is_shown_and_left() {
        let text = "fn f(x: i64) -> i64 { g(); g() }\nfn g() -> i64 { 1; }\n";
        let d = dir("fix-left", &[("a.rok", text)]);
        let file = d.join("a.rok");
        let (code, stdout, stderr) = rok(&["fix", file.to_str().unwrap()]);
        assert_eq!((code, stdout.as_str(), read(&file).as_str()), (Some(3), "", text));
        for fix in ["name it `_x`", "write `let _ = ` before it", "remove the `;`"] {
            assert!(stderr.contains(&format!("\nfix: {fix} (not applied: it may not be what you mean)\n")), "{fix}: {stderr}");
        }
        let found = json(&["fix", "--json", file.to_str().unwrap()]);
        let why = array(&found, "diagnostics").iter().map(|d| string(d.get("fix").unwrap(), "not_applied"));
        assert_eq!(why.collect::<Vec<_>>(), ["it may not be what you mean"; 3]);
        assert!(rok(&["check", file.to_str().unwrap()]).2.contains("\nfix: name it `_x`\n"), "only `fix` says why");
    }

    /// With its line, and in rounds: `d` is in what `a` is given. Calls, comments and what may stop the program stay, and so does a
    /// parameter, which is shown.
    #[test]
    fn an_unused_variable_is_removed_at_once() {
        let text = "fn f(xs: &[i64], i: i64, n: i64) {
    // the total
    let total = g();
    let a = { let d = 1; d };
    let b = 2; // why
    let c = /* how */ 3;
    let first = xs[i];
    let e =
        n;
\tlet h = e | 1;\t
}
fn g() -> i64 { let mut n = 0; n += 1; 1 }
";
        let left = "fn f(xs: &[i64], i: i64, n: i64) {
    // the total
    let _ = g();
     // why
    let c = /* how */ 3;
    let _ = xs[i];
}
fn g() -> i64 { let mut n = 0; n += 1; 1 }
";
        for (name, text, left) in
            [("lf", text.to_string(), left.to_string()), ("crlf", text.replace('\n', "\r\n"), left.replace('\n', "\r\n"))]
        {
            let d = dir(&format!("fix-unused-{name}"), &[("a.rok", &text)]);
            let file = d.join("a.rok");
            let (code, stdout, stderr) = rok(&["fix", file.to_str().unwrap()]);
            assert_eq!((code, read(&file)), (Some(3), left), "{stderr}");
            assert_eq!(stdout.matches(": fixed[R0223]: remove `").count(), 5, "{stdout}");
            assert_eq!(stderr.matches("fix: name it `_n` (not applied: it may not be what you mean)\n").count(), 2, "{stderr}");
            assert_eq!(stderr.matches("fix: remove `c` (not applied: it would remove a comment)\n").count(), 1, "{stderr}");
            assert_eq!(stderr.matches(": error").count(), 3, "{stderr}");
            assert_eq!(rok(&["fix", file.to_str().unwrap()]).1, "", "a second run has nothing to do");
        }
        // What stands on the line before it keeps its line.
        let d = dir("fix-unused-same-line", &[("a.rok", "fn f(n: i64) {\n    print_i64(n); let a = 1;\n    print_i64(n);\n}\n")]);
        assert_eq!(rok(&["fix", d.to_str().unwrap()]).0, Some(0));
        assert_eq!(read(&d.join("a.rok")), "fn f(n: i64) {\n    print_i64(n); \n    print_i64(n);\n}\n");
        // One error goes, and two that it hid come.
        let d = dir("fix-unused-two", &[("a.rok", "fn f(n: i64, m: i64) {\n    let a = n | m;\n}\n")]);
        let (code, _, stderr) = rok(&["fix", d.to_str().unwrap()]);
        assert_eq!((code, stderr.matches(": error").count()), (Some(3), 2), "{stderr}");
        assert_eq!(read(&d.join("a.rok")), "fn f(n: i64, m: i64) {\n}\n");
    }

    /// `i` is compared with a `u64`, and later needed as an `i64`: `0u64` may be the wrong way out.
    #[test]
    fn a_number_that_something_else_needs_as_an_i64_stays() {
        let text = "fn f(n: u64) { let i = 0; while i < n {} g(i); }\nfn g(x: i64) { print_i64(x); }\n";
        let d = dir("fix-moves", &[("a.rok", text)]);
        let file = d.join("a.rok");
        let (code, stdout, stderr) = rok(&["fix", file.to_str().unwrap()]);
        assert_eq!((code, stdout.as_str(), read(&file).as_str()), (Some(3), "", text));
        assert!(
            stderr.contains("(not applied: the function would still have errors or count down from a `u64`, so another fix may be meant)"),
            "{stderr}"
        );
    }

    /// No type error is left after `2u64`, and the program would stop with an overflow. After `mut x` the change is lost.
    #[test]
    fn what_would_hide_a_mistake_is_left() {
        let at = "fn at(xs: &[i64], i: u64) -> i64 { xs[i] }\nfn show(n: u64) { print_i64(i64(n)); }\n";
        let counts = [
            "let xs = [1, 2, 3]; let mut i = 2; let mut t = 0; while i >= 0 { t += at(&xs, i); i -= 1; } print_i64(t);",
            "let xs = [1, 2, 3]; let mut i = 2; let mut t = 0; while 0 <= i { t += at(&xs, i); i = i + 1; } print_i64(t);",
            "let have = 3; let want = 5; show(have); show(want); if have - want < 0 { print(\"few\"); }",
            "let have = 3; show(have); let missing = have - 5; print_i64(i64(missing));",
            // The error about the `u64` only shows once `.copy` is a call.
            "let sizes = [4u64, 5, 6]; let sorted = sizes.copy; let mut i = 2; while i >= 0 { show(sorted[0] * i); i -= 1; }",
            "let xs = [1, 2, 3]; let mut i = 2; while i > 0 { print_i64(at(&xs, i)); i += -1; }",
        ];
        let params = [
            "struct A { n: i64 }\nfn add(a: A, n: i64) { a.n = a.n + n; }\nfn main() { let a = A { n: 1 }; add(a, 5); print_i64(a.n); }\n",
            "fn swap(xs: [i64; 2]) { let x = xs[0]; xs[0] = xs[1]; xs[1] = x; }\nfn main() { swap([1, 2]); }\n",
            "fn add(x: i64) { x = x + 1; }\nfn main() { add(1); }\n",
            // `*low = *high` was meant.
            "fn raise(low: &mut i64, high: &mut i64) { if *low < *high { low = high; } }\nfn main() { let mut a = 1; let mut b = 5; raise(&mut a, &mut b); print_i64(a); }\n",
            "fn main() { let mut a = 1; let mut b = 5; let low = &mut a; let high = &mut b; if *low < *high { low = high; } print_i64(*low); }\n",
            // Both arguments would go into a variable of the same made-up name.
            "fn add(to: &mut i64, n: i64) -> i64 { *to += n; *to }\nfn main() { let mut a = 1; let _ = add(&mut a, add(&mut a, 2) * 3); let _ = add(&mut a, add(&mut a, 4) * 5); }\n",
            // And `.copy()`, which only costs time and memory.
            "fn first(xs: [i64; 99]) { print_i64(xs[0]); }\nfn main() { let xs = [7; 99]; first(xs); first(xs); }\n",
        ];
        let counts = counts.map(|body| (format!("{at}fn main() {{ {body} }}\n"), "count down from a `u64`"));
        let params = params.map(|text| (text.to_string(), "it may not be what you mean"));
        for (n, (text, why)) in counts.into_iter().chain(params).enumerate() {
            let d = dir(&format!("fix-hides-{n}"), &[("a.rok", &text)]);
            let (code, stdout, stderr) = rok(&["fix", d.to_str().unwrap()]);
            assert_eq!((code, stdout.as_str(), read(&d.join("a.rok"))), (Some(3), "", text), "{stderr}");
            assert!(stderr.contains("(not applied: ") && stderr.contains(why), "{stderr}");
        }
        let text = "fn f(xs: &[i64], ys: &[i64]) -> i64 { let zs = xs; if zs[0] < 1 { zs = ys; } zs[0] }\n";
        let d = dir("fix-mut-reference", &[("a.rok", text)]);
        assert_eq!(rok(&["fix", d.to_str().unwrap()]).0, Some(0));
        assert_eq!(read(&d.join("a.rok")), text.replace("let zs", "let mut zs"));
    }

    #[test]
    fn nothing_changes_if_a_name_is_not_sure() {
        let d = dir("fix-unsure", &[("a.rok", FIXABLE), ("b.rok", "fn f() {}\n"), ("ok.rok", FIXABLE), ("latin1.rok", "")]);
        let path = |name: &str| d.join(name).to_str().unwrap().to_string();
        let (code, stdout, stderr) = rok(&["fix", &path("a.rok"), &path("b.rok")]);
        assert_eq!((code, stdout.as_str()), (Some(3), ""));
        assert!(stderr.contains("(not applied: `f` is defined more than once"), "{stderr}");
        // A file that can't be read may define any name.
        std::fs::write(d.join("latin1.rok"), b"\xe9").unwrap();
        for other in ["latin1.rok", "missing.rok"] {
            assert_eq!(rok(&["fix", &path("ok.rok"), &path(other)]).0, Some(4));
        }
        assert_eq!((read(&d.join("a.rok")).as_str(), read(&d.join("ok.rok")).as_str()), (FIXABLE, FIXABLE));
        let broken = format!("{FIXABLE}fn g() {{ let = 1; }}\n");
        let d = dir("fix-syntax", &[("a.rok", &broken)]);
        let (code, stdout, stderr) = rok(&["fix", d.to_str().unwrap()]);
        assert_eq!((code, stdout.as_str(), read(&d.join("a.rok"))), (Some(3), "", broken));
        assert!(stderr.contains("(not applied: the file has syntax errors)"), "{stderr}");
        // Several programs in one folder each have a `main`, which nobody calls. Only the first is checked for borrows.
        let main = |n: usize| format!("fn main() {{\n    let x = {n};\n    x = 2;\n    print_i64(x);\n}}\n");
        let d = dir("fix-mains", &[("a.rok", &main(1)), ("b.rok", &main(3))]);
        assert_eq!(rok(&["fix", d.to_str().unwrap()]).0, Some(3));
        assert_eq!(read(&d.join("a.rok")), main(1).replace("let x", "let mut x"));
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_cannot_be_written_stays_and_the_others_are_fixed() {
        use std::os::unix::fs::PermissionsExt as _;
        let d = dir("fix-read-only", &[("a.rok", FIXABLE), ("b.rok", &FIXABLE.replace("fn f", "fn g"))]);
        std::fs::set_permissions(d.join("a.rok"), std::fs::Permissions::from_mode(0o444)).unwrap();
        let found = json(&["fix", "--json", d.to_str().unwrap()]);
        assert_eq!(found.get("exit").unwrap().to_string(), "4");
        assert_eq!(array(&found, "changed"), [d.join("b.rok").to_str().unwrap().into()]);
        assert_eq!((array(&found, "fixes").len(), read(&d.join("a.rok")).as_str()), (2, FIXABLE));
        let [failed, error] = array(&found, "diagnostics") else { panic!("{found}") };
        assert!(string(failed, "message").contains("read-only"), "{found}");
        assert_eq!(string(error.get("fix").unwrap(), "not_applied"), "the file was left as it is");
    }

    /// The programs with errors that tests/check.rs has, each in a folder of its own: its name, and the folder.
    fn wrong_programs(name: &str) -> Vec<(String, std::path::PathBuf)> {
        let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/check/err");
        let mut found: Vec<_> = std::fs::read_dir(from).unwrap().map(|e| e.unwrap().path()).collect();
        found.sort();
        let of = |path: &std::path::PathBuf| {
            let program = path.file_stem().unwrap().to_str().unwrap().to_string();
            let text = read(path);
            let mut files = vec![("a.rok", String::new())];
            for line in text.split_inclusive('\n') {
                if let Some(name) = line.strip_prefix("//# ") {
                    files.push((name.trim(), String::new()));
                }
                files.last_mut().unwrap().1.push_str(line);
            }
            let files: Vec<_> = files.iter().map(|(name, text)| (*name, text.as_str())).collect();
            let d = dir(&format!("{name}/{program}"), &files);
            (program, d)
        };
        found.iter().map(of).collect()
    }

    /// Each error by its code and message, and how often it is there.
    fn errors(found: &Json) -> BTreeMap<(String, String), usize> {
        let mut all = BTreeMap::new();
        for d in array(found, "diagnostics") {
            *all.entry((string(d, "code").to_string(), string(d, "message").to_string())).or_default() += 1;
        }
        all
    }

    #[test]
    fn every_diagnostic_of_the_wrong_programs_has_a_code_with_a_page_and_a_json_form() {
        let help = json(&["help", "check", "--json"]);
        let schema = array(&help, "commands")[0].get("output").unwrap();
        let mut count = 0;
        for (name, folder) in wrong_programs("fix-codes") {
            let args = ["check", "--all-errors", folder.to_str().unwrap()];
            let stderr = rok(&args).2;
            let found = json(&[&args[..], &["--json"]].concat());
            validate(schema, &found).unwrap();
            for d in array(&found, "diagnostics") {
                let code = d.get("code").and_then(Json::as_str).unwrap_or_else(|| panic!("{name}: no code: {d}"));
                assert!(explain(code).is_some(), "{name}: {code} has no page");
                // The same place, code and message as in the text.
                let place = d.get("place").unwrap();
                let start = place.get("start").unwrap();
                let at = |of: &str| start.get(of).unwrap().to_string();
                let line = format!("{}:{}:{}: error[{code}]: {}\n", string(place, "path"), at("line"), at("column"), string(d, "message"));
                assert!(stderr.contains(&line), "{name}: {line} isn't in {stderr}");
                count += 1;
            }
            assert_eq!(stderr.matches(": error").count(), array(&found, "diagnostics").len(), "{name}");
        }
        assert!(count > 300, "{count}");
    }

    #[test]
    fn fixing_the_wrong_programs_takes_errors_away_and_brings_none() {
        let mut count = 0;
        for (name, folder) in wrong_programs("fix-corpus") {
            let folder = folder.to_str().unwrap();
            let before = errors(&json(&["check", "--all-errors", "--json", folder]));
            let found = json(&["fix", "--all-errors", "--json", folder]);
            let made = array(&found, "fixes").len();
            count += made;
            let after = json(&["check", "--all-errors", "--json", folder]);
            let mut new = 0;
            for (error, n) in errors(&after) {
                let more = n.saturating_sub(before.get(&error).copied().unwrap_or(0));
                // What only something unused used, if that alone can't be removed.
                assert!(more == 0 || error.0 == "R0223", "{name}: {error:?} is new");
                new += more;
            }
            let gone = before.values().sum::<usize>() + new - errors(&after).values().sum::<usize>();
            assert_eq!(gone, made, "{name}: one error for each fix");
            assert_eq!(array(&json(&["fix", "--check", "--json", folder]), "fixes"), [], "{name}: a second run has nothing to do");
            // What is left has its reason, and none is that the engine refused.
            for d in array(&found, "diagnostics").iter().filter_map(|d| d.get("fix")) {
                assert!(
                    [
                        "it may not be what you mean",
                        "the function would still have errors or count down from a `u64`, so another fix may be meant"
                    ]
                    .contains(&string(d, "not_applied")),
                    "{name}: {d}"
                );
            }
        }
        println!("{count} fixes");
        assert!(count >= 10, "{count}");
    }

    #[test]
    fn explain_prints_a_page_a_list_or_near_codes() {
        let (code, page, _) = rok(&["explain", "r0306"]);
        assert!(code == Some(0) && page.starts_with("R0306: something is used while"), "{page}");
        assert!(page.contains("\nWrong:\n\n    ") && !page.contains(['\u{1b}', '#']), "{page}");
        let (code, list, _) = rok(&["explain"]);
        assert_eq!((code, list.lines().count()), (Some(0), rok::explain::all().count()));
        assert!(list.contains("\nR0306  something is used while"), "{list}");
        let says = "rok explain: there is no error code `R0310`. Near it: R0309, R0308, R0307. `rok explain` lists all\n";
        assert_eq!(rok(&["explain", "R0310"]), (Some(2), String::new(), says.into()));
        let page = json(&["explain", "--json", "R0306"]);
        assert!(string(&array(&page, "errors")[0], "text").starts_with("# R0306: "));
        assert!(array(&json(&["explain", "--json"]), "errors").iter().all(|e| e.get("text").is_none()));
    }
}

/// The commands as one table: `--json`, `rok check` and `rok mcp` (docs/cli.md).
mod table {
    use std::io::Write as _;
    use std::path::Path;
    use std::process::{Command, Stdio};

    use rok::cli::json::{Json, parse};
    use rok::cli::schema::validate;

    use super::{FIXABLE, FORMATTED, ON_A_MAC, UNFORMATTED, dir, rok};

    fn at<'a>(json: &'a Json, path: &str) -> &'a Json {
        path.split('.').fold(json, |json, name| match name.parse::<usize>() {
            Ok(i) => &json.as_array().unwrap()[i],
            Err(_) => json.get(name).unwrap_or_else(|| panic!("no {name} in {json}")),
        })
    }

    /// `rok mcp` in `folder`, given these messages and then the end of its input.
    fn mcp(folder: &Path, args: &[&str], messages: &[String]) -> Vec<Json> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_rok"));
        command.arg("mcp").args(args).current_dir(folder).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        child.stdin.take().unwrap().write_all(messages.join("\n").as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert_eq!((out.status.code(), String::from_utf8_lossy(&out.stderr).as_ref()), (Some(0), ""));
        String::from_utf8(out.stdout).unwrap().lines().map(|line| parse(line).unwrap()).collect()
    }

    fn request(id: usize, method: &str, params: &str) -> String {
        let meta = r#""_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}"#;
        let comma = if params.is_empty() { "" } else { "," };
        format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{{{params}{comma}{meta}}}}}"#)
    }

    fn call(id: usize, tool: &str, arguments: &str) -> String {
        request(id, "tools/call", &format!(r#""name":"{tool}","arguments":{arguments}"#))
    }

    #[test]
    fn help_and_the_tool_list_show_the_same_schemas() {
        let (code, help, _) = rok(&["help", "--json"]);
        assert_eq!(code, Some(0));
        let help = parse(&help).unwrap();
        let commands: Vec<&Json> = at(&help, "commands").as_array().unwrap().iter().filter(|c| c.get("input").is_some()).collect();
        let answers = mcp(Path::new("."), &[], &[request(1, "tools/list", "")]);
        let tools = at(&answers[0], "result.tools").as_array().unwrap();
        assert_eq!(tools.len(), commands.len());
        for (tool, command) in tools.iter().zip(commands) {
            for (theirs, ours) in [("name", "name"), ("inputSchema", "input"), ("outputSchema", "output")] {
                assert_eq!(at(tool, theirs), at(command, ours));
            }
        }
        let hint = |name: &str, hint: &str| {
            let tool = tools.iter().find(|t| at(t, "name").as_str() == Some(name)).unwrap();
            at(tool, "annotations").get(hint).unwrap() == &Json::Bool(true)
        };
        assert!(!hint("fmt", "readOnlyHint") && hint("fmt", "destructiveHint") && hint("check", "readOnlyHint"));
    }

    /// Each command with each of its exit codes, against the schema it declares.
    #[test]
    fn the_json_output_of_every_command_fits_its_schema() {
        let files = [
            ("ok.rok", FORMATTED),
            ("ugly.rok", UNFORMATTED),
            ("bad.rok", "fn f( {\n"),
            ("latin1.txt", ""),
            ("main.rok", "fn main() -> i64 { print(\"é\"); 7 }\n"),
            // A code, a second place and a fix.
            ("wrong.rok", "fn g(x: u64) {}\nfn h() { let a = 1; g(a); }\n"),
            ("fixable.rok", FIXABLE),
            ("unused.rok", "fn f(x: i64) {}\n"),
        ];
        let d = dir("table-json", &files);
        std::fs::write(d.join("latin1.txt"), b"\xe9").unwrap();
        let file = |name: &str| d.join(name).to_str().unwrap().to_string();
        let (ok, ugly, bad, latin1, missing) =
            (&file("ok.rok"), &file("ugly.rok"), &file("bad.rok"), &file("latin1.txt"), &file("missing"));
        let (fixable, unused) = (&file("fixable.rok"), &file("unused.rok"));
        let (main, wrong, program) = (&file("main.rok"), &file("wrong.rok"), &file("program"));
        let cases: &[(&[&str], i32)] = &[
            (&["build", main, "--output", program], if ON_A_MAC { 0 } else { 5 }),
            (&["build", main, "--output", main], if ON_A_MAC { 2 } else { 5 }),
            (&["build", ok, "--output", missing], if ON_A_MAC { 3 } else { 5 }),
            (&["build", bad], 3),
            (&["build", missing], 4),
            (&["run", main, "--", "x"], if ON_A_MAC { 7 } else { 5 }),
            (&["run", bad], 3),
            (&["run", missing], 4),
            (&["check", main], 0),
            (&["check", main, wrong], 3),
            (&["check", ok], 0),
            (&["check", ok, bad], 3),
            (&["check", bad, latin1], 4),
            (&["fmt", "--check", ok], 0),
            (&["fmt", "--check", ugly], 1),
            (&["fmt", ugly, bad], 3),
            (&["fmt", missing], 4),
            (&["fix", "--check", main], 0),
            (&["fix", "--check", fixable], 1),
            (&["fix", "--diff", fixable], 1),
            (&["fix", fixable], 0),
            (&["fix", "--check", unused], 3),
            (&["fix", unused], 3),
            (&["fix", missing], 4),
            (&["explain"], 0),
            (&["explain", "R0306"], 0),
            (&["explain", "R0310"], 2),
            (&["help"], 0),
            (&["help", "fmt"], 0),
            (&["help", "nope"], 2),
            (&["version"], 0),
        ];
        let help = parse(&rok(&["help", "--json"]).1).unwrap();
        let commands = at(&help, "commands").as_array().unwrap();
        for (args, exit) in cases {
            // Before the rest: after a `--` it would be the program's.
            let args: Vec<&str> = [args[0], "--json"].into_iter().chain(args[1..].iter().copied()).collect();
            let (code, stdout, stderr) = rok(&args);
            assert_eq!((code, stderr.as_str()), (Some(*exit), ""), "{args:?}");
            assert_eq!(stdout.lines().count(), 1, "{stdout}");
            let json = parse(stdout.trim_end()).unwrap();
            let command = commands.iter().find(|c| at(c, "name").as_str() == Some(args[0])).unwrap();
            validate(at(command, "output"), &json).unwrap_or_else(|e| panic!("{args:?}: {e}\n{json}"));
            assert_eq!(at(&json, "exit").to_string(), exit.to_string());
            let ran = json.get("program_exit").is_some();
            assert_eq!(at(&json, "diagnostics").as_array().unwrap().is_empty(), *exit < 2 || ran, "{json}");
            assert_eq!(ran, *exit == 7, "{json}");
        }
        for command in commands.iter().filter(|c| c.get("output").is_some()) {
            let name = at(command, "name").as_str().unwrap();
            assert!(cases.iter().any(|(args, _)| args[0] == name), "add {name} to the cases");
        }
    }

    #[test]
    fn check_shows_the_place_and_the_line() {
        let d = dir("table-check", &[("bad.rok", "// é\nfn f() { é; }\n"), ("ok.rok", UNFORMATTED)]);
        let file = d.join("bad.rok");
        let (code, stdout, stderr) = rok(&["check", d.to_str().unwrap()]);
        assert_eq!((code, stdout.as_str()), (Some(3), ""));
        assert!(stderr.starts_with(&format!("{}:2:10: error[R0003]: ", file.display())), "{stderr}");
        assert!(stderr.contains("\n2 | fn f() { é; }\n  |          ^\n"), "{stderr}");
        let json = parse(rok(&["check", "--json", file.to_str().unwrap()]).1.trim_end()).unwrap();
        let place = at(&json, "diagnostics.0.place");
        assert_eq!(at(place, "path").as_str(), file.to_str());
        assert_eq!(at(place, "start").to_string(), r#"{"offset":15,"line":2,"column":10}"#);
        assert_eq!(at(&json, "diagnostics.0.source").as_str(), Some("fn f() { é; }"));
        assert_eq!(rok(&["check", d.join("ok.rok").to_str().unwrap()]), (Some(0), String::new(), String::new()));
    }

    #[test]
    fn many_errors_are_cut_short_and_counted() {
        let bad = |file: &str| (0..150).fold(String::new(), |all, i| all + &format!("fn {file}{i}() {{ let = 1; }}\n"));
        let d = dir("table-many", &[("a.rok", &bad("a")), ("b.rok", &bad("b"))]);
        let folder = d.to_str().unwrap();
        let answer = |args: &[&str]| parse(rok(args).1.trim_end()).unwrap();
        let all = answer(&["check", "--json", "--all-errors", folder]);
        let total = at(&all, "diagnostics").as_array().unwrap().len();
        assert!(total > 200 && at(&all, "omitted").to_string() == "0", "{total}");
        for command in ["check", "fmt"] {
            let some = answer(&[command, "--json", folder]);
            assert_eq!(at(&some, "diagnostics").as_array().unwrap().len(), 200);
            assert_eq!(at(&some, "omitted").to_string(), (total - 200).to_string());
            let stderr = rok(&[command, folder]).2;
            let last = format!("rok {command}: {} more not shown: `--all-errors` shows every one", total - 200);
            assert_eq!(stderr.lines().last(), Some(last.as_str()));
            assert!(!rok(&[command, "--all-errors", folder]).2.contains("not shown"));
        }
    }

    /// Each file has its own twenty.
    #[test]
    fn twenty_unknown_names_of_each_file_get_a_hint() {
        let bad = |file: &str| (10..35).map(|n| format!("fn {file}_{n}() {{ count{file}_{n}(); }}\n")).collect::<Vec<_>>().concat();
        let known = (10..35).map(|n| format!("fn count_{n}() {{}}\n")).collect::<Vec<_>>().concat();
        let d = dir("table-hints", &[("a.rok", &bad("a")), ("b.rok", &bad("b")), ("known.rok", &known)]);
        let stderr = rok(&["check", d.to_str().unwrap()]).2;
        assert_eq!((stderr.matches("unknown function").count(), stderr.matches("did you mean").count()), (50, 40), "{stderr}");
    }

    /// Past 10,000 in a file they are only counted, and every command that reads it says how many.
    #[test]
    fn errors_that_are_not_kept_are_counted() {
        let text = (0..12_345).fold(String::new(), |all, i| all + &format!("fn f{i}() {{ let = 1; }}\n"));
        let d = dir("table-unkept", &[("a.rok", &text)]);
        let file = d.join("a.rok");
        let file = file.to_str().unwrap();
        for command in [&["check"][..], &["fmt", "--check"], &["fmt"], &["build"], &["run"]] {
            for (flags, shown) in [(&["--all-errors"][..], 10_000), (&[], 100)] {
                let args = |json: &[&'static str]| [command, flags, json].concat();
                let run = |json| rok(&args(json).into_iter().chain([file]).collect::<Vec<_>>());
                let json = parse(run(&["--json"]).1.trim_end()).unwrap();
                assert_eq!(at(&json, "diagnostics").as_array().unwrap().len(), shown, "{command:?}");
                assert_eq!(at(&json, "omitted").to_string(), (12_345 - shown).to_string(), "{command:?}");
                let (code, _, stderr) = run(&[]);
                let how = if shown == 100 {
                    "`--all-errors` shows 9900 of them"
                } else {
                    "rok keeps only the first 10000 syntax errors of a file"
                };
                let last = format!("rok {}: {} more not shown: {how}", command[0], 12_345 - shown);
                assert_eq!((code, stderr.lines().last()), (Some(3), Some(last.as_str())), "{command:?}");
            }
        }
    }

    #[test]
    fn a_file_that_is_not_utf_8_has_one_error_with_its_place() {
        let d = dir("table-utf-8", &[]);
        let file = d.join("a.rok");
        std::fs::write(&file, b"fn f() {}\n// \xc3\xa9\xe9 x\n").unwrap();
        let name = file.to_str().unwrap();
        for command in ["check", "fmt", "build", "run"] {
            let line = format!("{name}:2:5: error[R0001]: not UTF-8 text\n");
            assert_eq!(rok(&[command, name]), (Some(4), String::new(), line), "{command}");
            let json = parse(rok(&[command, "--json", name]).1.trim_end()).unwrap();
            assert_eq!(at(&json, "diagnostics").as_array().unwrap().len(), 1);
            assert_eq!(at(&json, "diagnostics.0.code").as_str(), Some("R0001"));
            assert_eq!(at(&json, "diagnostics.0.place.start").to_string(), r#"{"offset":15,"line":2,"column":5}"#);
        }
    }

    #[test]
    fn a_syntax_error_shows_its_code() {
        let d = dir("table-code", &[("a.rok", "fn f() { let = 1; }\n")]);
        let file = d.join("a.rok");
        let name = file.to_str().unwrap();
        for command in ["check", "fmt", "build", "run"] {
            let stderr = rok(&[command, name]).2;
            assert!(stderr.starts_with(&format!("{name}:1:14: error[R0021]: expected a name\n")), "{stderr}");
            let json = parse(rok(&[command, "--json", name]).1.trim_end()).unwrap();
            assert_eq!(at(&json, "diagnostics.0.code").as_str(), Some("R0021"), "{command}");
        }
    }

    #[test]
    fn a_file_named_twice_is_one_file() {
        let d = dir("table-twice", &[("a.rok", UNFORMATTED), ("b/c.rok", UNFORMATTED)]);
        let run = |args: &[&str]| {
            let out = Command::new(env!("CARGO_BIN_EXE_rok")).args(args).current_dir(&d).output().unwrap();
            parse(String::from_utf8(out.stdout).unwrap().trim_end()).unwrap()
        };
        for (paths, found) in [
            (&["a.rok", "a.rok", "./a.rok"][..], r#"["a.rok"]"#),
            (&["a.rok", "."], r#"["a.rok","./b/c.rok"]"#),
            (&[".", "a.rok", "b", "."], r#"["./a.rok","./b/c.rok"]"#),
        ] {
            let json = run(&[&["fmt", "--check", "--json"], paths].concat());
            assert_eq!(at(&json, "unformatted").to_string(), found);
            assert_eq!(at(&json, "file_count").to_string(), found.matches("rok").count().to_string());
        }
        assert_eq!(at(&run(&["check", "--json", "missing"]), "file_count").to_string(), "0");
    }

    /// What a terminal would act on is spelled out in messages. The list `fmt` prints is for programs too, and
    /// here for one: a name in it is as it is.
    #[cfg(unix)]
    #[test]
    fn a_file_name_cannot_talk_to_the_terminal() {
        let name = "\u{1b}[2J\u{202e}.rok";
        let d = dir("table-names", &[(name, "fn f( {\n")]);
        for command in ["check", "fmt"] {
            let stderr = rok(&[command, d.to_str().unwrap()]).2;
            assert!(stderr.contains("\\u{1b}[2J\\u{202e}.rok") && !stderr.contains(['\u{1b}', '\u{202e}']), "{stderr:?}");
            let stderr = rok(&[command, d.join(format!("no{name}")).to_str().unwrap()]).2;
            assert!(stderr.contains("no\\u{1b}[2J") && !stderr.contains('\u{1b}'), "{stderr:?}");
        }
        std::fs::write(d.join(name), UNFORMATTED).unwrap();
        assert_eq!(rok(&["fmt", d.to_str().unwrap()]).1, format!("{}\n", d.join(name).display()));
    }

    /// The names, texts and times of all files in a folder.
    fn contents(folder: &Path) -> Vec<(std::path::PathBuf, String, std::time::SystemTime)> {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(folder).unwrap() {
            let entry = entry.unwrap();
            let changed = entry.metadata().unwrap().modified().unwrap();
            found.push((entry.path(), std::fs::read_to_string(entry.path()).unwrap(), changed));
        }
        found.sort();
        found
    }

    /// The annotations against what each tool does to files that `fmt` would change.
    #[test]
    fn a_tool_that_says_it_only_reads_changes_nothing() {
        let tools = mcp(Path::new("."), &[], &[request(1, "tools/list", "")]);
        let mut readers = Vec::new();
        for tool in at(&tools[0], "result.tools").as_array().unwrap() {
            let name = at(tool, "name").as_str().unwrap();
            let d = dir("table-effects", &[("ugly.rok", UNFORMATTED), ("bad.rok", "fn f( {\n")]);
            let before = contents(&d);
            let takes_paths = at(tool, "inputSchema.properties").get("paths").is_some();
            mcp(&d, &[], &[call(1, name, if takes_paths { r#"{"paths":["ugly.rok","bad.rok"]}"# } else { "{}" })]);
            let same = contents(&d) == before;
            if at(tool, "annotations.readOnlyHint") == &Json::Bool(true) {
                assert!(same, "{name}");
                readers.push(name);
            } else {
                assert!(!same || name != "fmt", "fmt changes a file, or this test sees nothing");
            }
        }
        assert_eq!(readers, ["check", "explain", "help", "version"]);
    }

    #[test]
    fn version_and_help_are_the_options_of_the_same_name() {
        assert_eq!(rok(&["version"]), rok(&["--version"]));
        assert_eq!(rok(&["help"]), rok(&["--help"]));
        assert_eq!(rok(&["help", "fmt"]), rok(&["fmt", "--help"]));
        assert_eq!(rok(&["help", "nope"]).0, Some(2));
    }

    #[test]
    fn an_mcp_session_formats_and_checks() {
        let d = dir("table-mcp", &[("src/ugly.rok", UNFORMATTED), ("src/bad.rok", "fn f( {\n")]);
        let answers = mcp(
            &d,
            &[],
            &[
                request(1, "server/discover", ""),
                call(2, "fmt", r#"{"paths":["src/ugly.rok"],"check":true}"#),
                call(3, "fmt", r#"{"paths":["src/ugly.rok"]}"#),
                call(4, "check", r#"{"paths":["src"]}"#),
                call(5, "check", r#"{"paths":["none"]}"#),
            ],
        );
        assert_eq!(answers.iter().map(|a| at(a, "id").to_string()).collect::<Vec<_>>(), ["1", "2", "3", "4", "5"]);
        assert!(answers.iter().all(|a| at(a, "result.resultType").as_str() == Some("complete")));
        assert_eq!(at(&answers[0], "result.supportedVersions").to_string(), r#"["2026-07-28"]"#);
        let output = |i: usize| at(&answers[i], "result.structuredContent");
        assert_eq!(
            output(1).to_string(),
            r#"{"exit":1,"diagnostics":[],"omitted":0,"file_count":1,"changed":[],"unformatted":["src/ugly.rok"]}"#
        );
        assert_eq!(
            output(2).to_string(),
            r#"{"exit":0,"diagnostics":[],"omitted":0,"file_count":1,"changed":["src/ugly.rok"],"unformatted":[]}"#
        );
        assert_eq!(std::fs::read_to_string(d.join("src/ugly.rok")).unwrap(), FORMATTED);
        assert_eq!(at(output(3), "diagnostics.0.place.path").as_str(), Some("src/bad.rok"));
        assert_eq!(at(output(3), "exit").to_string(), "3");
        let failed: Vec<_> = answers[1..].iter().map(|a| at(a, "result.isError") == &Json::Bool(true)).collect();
        assert_eq!(failed, [false, false, false, true]);
        // The text says the same, for a client that reads only that.
        assert_eq!(at(&answers[3], "result.content.0.text").as_str(), Some(output(3).to_string().as_str()));
        // And it is what the command line prints.
        let same = Command::new(env!("CARGO_BIN_EXE_rok")).args(["check", "--json", "src"]).current_dir(&d).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&same.stdout).trim_end(), output(3).to_string());
    }

    #[test]
    fn a_client_that_knows_only_the_handshake_is_served() {
        let d = dir("table-handshake", &[("a.rok", FORMATTED)]);
        let plain =
            |id: usize, method: &str, params: &str| format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{params}}}"#);
        let list = plain(1, "tools/list", "{}");
        let hello = r#"{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}"#;
        let answers = mcp(
            &d,
            &[],
            &[
                list.clone(),
                plain(2, "initialize", hello),
                r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#.into(),
                plain(3, "ping", "{}"),
                list,
                plain(4, "tools/call", r#"{"name":"check","arguments":{"paths":["a.rok"]}}"#),
            ],
        );
        assert_eq!(answers.len(), 5);
        // Before the handshake, a request must name its revision; the error says which.
        assert!(at(&answers[0], "error.message").as_str().unwrap().contains("2026-07-28"));
        assert_eq!(at(&answers[1], "result.protocolVersion").as_str(), Some("2025-11-25"));
        assert_eq!(at(&answers[2], "result").to_string(), "{}");
        assert!(at(&answers[3], "result.tools").as_array().is_some());
        assert_eq!(at(&answers[4], "result.isError"), &Json::Bool(false));
    }

    #[test]
    fn a_tool_stays_in_its_folder() {
        let d = dir("table-root", &[("in/a.rok", FORMATTED), ("out/b.rok", UNFORMATTED)]);
        let outside = d.join("out/b.rok");
        #[cfg(unix)]
        std::os::unix::fs::symlink("../out", d.join("in/link")).unwrap();
        #[cfg(unix)]
        let linked = ["link", "link/b.rok", "link/none", "link/none/x"];
        #[cfg(not(unix))]
        let linked = [];
        let full = [outside.to_str().unwrap(), "..", "../out/b.rok", "../none", "../out/none", "none/../../out/b.rok", "/"];
        for path in full.into_iter().chain(linked) {
            let arguments = format!(r#"{{"paths":["a.rok",{}]}}"#, Json::from(path));
            let answers = mcp(&d.join("in"), &[], &[call(1, "fmt", &arguments)]);
            assert_eq!(at(&answers[0], "result.isError"), &Json::Bool(true), "{path}");
            assert!(at(&answers[0], "result.content.0.text").as_str().unwrap().contains(" is outside "), "{path}: {}", answers[0]);
        }
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), UNFORMATTED);
        // A symlink to what isn't there yet: writing to it would create that. Only `build` writes a new file.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("../out/none.rok", d.join("in/dangle")).unwrap();
            std::os::unix::fs::symlink("loop", d.join("in/loop")).unwrap();
            for output in ["dangle", "./dangle", "dangle/", "dangle/.", "dangle/x/y", "dangle/../x", "loop"] {
                let answers = mcp(&d.join("in"), &[], &[call(1, "build", &format!(r#"{{"paths":["a.rok"],"output":"{output}"}}"#))]);
                let text = at(&answers[0], "result.content.0.text").as_str().unwrap();
                assert!(text.contains("a symlink that leads nowhere"), "{output}: {text}");
            }
        }
        // A path too long to look up whole: opened from the folder, it is the short one behind the link.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("..", d.join("in/s")).unwrap();
            let long = format!("{}s/out/b.rok", "s/in/".repeat(1100 / 5));
            let answers = mcp(&d.join("in"), &[], &[call(1, "fmt", &format!(r#"{{"paths":["{long}"]}}"#))]);
            assert_eq!(at(&answers[0], "result.isError"), &Json::Bool(true), "{}", answers[0]);
            // The reviewer's way there: the link's own name behind many `s/../`.
            for steps in [100, 150, 180, 190, 195, 200, 210, 250] {
                let path = format!("{}link/b.rok", "a.d/../".repeat(steps));
                std::fs::create_dir_all(d.join("in/a.d")).unwrap();
                let answers = mcp(&d.join("in"), &[], &[call(1, "fmt", &format!(r#"{{"paths":["{path}"]}}"#))]);
                assert_eq!(at(&answers[0], "result.isError"), &Json::Bool(true), "{steps}: {}", answers[0]);
            }
            assert_eq!(std::fs::read_to_string(&outside).unwrap(), UNFORMATTED);
        }
        // What doesn't exist yet, in the folder, is fine.
        std::fs::write(d.join("in/main.rok"), "fn main() {}\n").unwrap();
        for (output, exit) in [("new", "0"), ("other/deep/er", "4"), ("./new", "0"), ("./new/", "4")] {
            let answers = mcp(&d.join("in"), &[], &[call(1, "build", &format!(r#"{{"paths":["main.rok"],"output":"{output}"}}"#))]);
            let exit = if ON_A_MAC { exit } else { "5" };
            assert_eq!(at(&answers[0], "result.structuredContent.exit").to_string(), exit, "{output}");
        }
        // Told otherwise, it may.
        let answers = mcp(&d.join("in"), &["--root", ".."], &[call(1, "fmt", r#"{"paths":["out/b.rok"]}"#)]);
        assert_eq!(at(&answers[0], "result.structuredContent.changed").to_string(), r#"["out/b.rok"]"#);
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), FORMATTED);
    }
}

/// Programs from their source to what they do.
mod programs {
    use std::fs;
    use std::path::Path;
    use std::process::Command;

    use rok::cli::program::{NoProgram, Program, faults, link};

    use super::emulator::{Ended, How, Writes, execute};
    use super::{ON_A_MAC, RELEASE_HERE, dir, rok};

    const HELLO: &str = include_str!("fixtures/hello.rok");
    const FIB: &str = include_str!("fixtures/fib.rok");
    const SIEVE: &str = include_str!("fixtures/sieve.rok");
    const STRUCTS: &str = "struct Point { x: i64, on: bool }
struct Line { from: Point, to: Point, ends: [Point; 2] }

fn moved(mut p: Point, by: i64) -> Point {
    p.x += by;
    p
}

fn length(l: &Line) -> i64 {
    l.to.x - l.from.x + l.ends[1].x
}

fn main() {
    let a = Point { x: 1, on: true };
    let b = moved(a, 10);
    let l = Line { from: a, to: b, ends: [a, b] };
    print_i64(length(&l));
    if l.ends[0].on { print(\"on\") }
}
";
    /// Names the system has too.
    const NAMES: &str = "fn _write(x: i64) -> i64 { x + 1 }
fn _exit() -> i64 { _write(1) }
fn start() {}
fn write() -> i64 { start(); _exit() * 3 }
fn main() -> i64 { write() }
";
    /// Stops on line 3 at column 5, with 10 lines printed.
    const BOUNDS: &str = "fn at(items: &[i64], i: i64) -> i64 {
    // The place is found by its node, so a comment moves it.
    items[i]
}

fn main() {
    let items = [7; 10];
    let mut i = 0;
    loop {
        print_i64(at(&items, i));
        i += 1;
    }
}
";
    const OVERFLOW: &str = "fn main() -> i64 { let big = 9223372036854775807; print(\"é\"); big + 1 }\n";

    /// Shows numbers, a text of two lines and a `bool`.
    const DEBUG: &str = "fn _show(n: u64) -> u64 {
    debug(n); n / 2
}

fn main() -> i64 {
    debug(\"é: 1\\n2\"); print(\"é\");
    let half = _show(_show(18446744073709551615) - 9223372036854775800);

    debug(half < 9); i64(half)
}
";

    /// Shows more than an answer in JSON keeps, and then stops itself.
    const FLOOD: &str = "fn main() {
    let mut i = 0;
    while i < 5000 { debug(i); i += 1; }
    let big = 9223372036854775807;
    debug(big + i);
}
";

    /// Its bytes, for the files in this order.
    fn linked(files: &[(&str, &str)]) -> Vec<u8> {
        let mut program = Program::new();
        for (path, text) in files {
            program.add(Path::new(path), (*text).into());
        }
        let view = program.view();
        assert_eq!(faults(view, true), []);
        link(view, "test").unwrap().bytes().to_vec()
    }

    fn emulated(text: &str) -> Ended {
        execute(&linked(&[("a.rok", text)]), Writes::ALL, |_, _| ())
    }

    fn ended(output: &str, errors: &str, how: How) -> Ended {
        Ended { output: output.into(), errors: errors.into(), how }
    }

    /// Each program, what it prints and its exit code.
    fn all() -> Vec<(&'static str, String, String, i32)> {
        let small = |text: &str, large: &str, small: &str| {
            assert!(text.contains(large));
            text.replace(large, small)
        };
        vec![
            ("hello", HELLO.into(), "Hello, world!\n".into(), 0),
            ("fib", small(FIB, "fib(35)", "fib(15)"), "610\n".into(), 0),
            ("sieve", small(SIEVE, "50_000_000", "1_000"), "168\n".into(), 0),
            ("structs", STRUCTS.into(), "21\non\n".into(), 0),
            ("names", NAMES.into(), String::new(), 6),
            ("text", "fn main() { print(\"\"); print(\"é \\u{1F600}\\\"\\n\"); }".into(), "\né 😀\"\n\n".into(), 0),
            ("number", "fn main() -> i64 { if 1 < 2 { return 255; } 3 }".into(), String::new(), 255),
        ]
    }

    #[test]
    fn programs_do_what_their_source_says_in_the_emulator() {
        for (name, text, output, code) in all() {
            assert_eq!(emulated(&text), ended(&output, "", How::Exit(code)), "{name}");
        }
        for n in ["256", "-1", "9223372036854775807"] {
            let ended = emulated(&format!("fn main() -> i64 {{ {n} }}"));
            assert!(ended.how == How::Trap(1) && ended.errors.starts_with(b"panic: `main` returned a number that is no"), "{ended:?}");
        }
        let numbers = "7\n".repeat(10);
        assert_eq!(emulated(BOUNDS).output, numbers.as_bytes());
        assert_eq!(emulated(BOUNDS).how, How::Trap(1));
        let overflow = emulated(OVERFLOW);
        assert_eq!((overflow.output.as_slice(), overflow.how), ("é\n".as_bytes(), How::Trap(1)));
        assert!(overflow.errors.starts_with(b"panic: integer overflow at node "), "{overflow:?}");
    }

    #[test]
    fn the_same_files_give_the_same_bytes_in_any_order_and_of_any_text() {
        let (a, b) = (("a.rok", "fn main() { print(\"a\"); b(); }"), ("b.rok", "fn b() { print(\"b\"); print(\"a\"); }"));
        let bytes = linked(&[a, b]);
        assert_eq!(linked(&[b, a]), bytes);
        assert_eq!(linked(&[a, ("b.rok", "// b\nfn b() {\n    print(\"b\");\n    print(\"a\");\n}\n")]), bytes);
        assert_eq!(execute(&bytes, Writes::ALL, |_, _| ()), ended("a\nb\na\n", "", How::Exit(0)));
        assert_ne!(linked(&[a, ("b.rok", "fn b() { print(\"c\"); }")]), bytes);
    }

    /// Neither the functions' order nor that of their texts, which are in the file in the order they are first used, comes from
    /// the files.
    #[test]
    fn moving_a_definition_changes_no_byte_of_the_program() {
        let items = [
            "struct Pair { a: i64, b: i64 }",
            "fn main() -> i64 { print(\"main\"); zero(); _write(Pair { a: 1, b: 2 }) + last(3) }",
            "fn zero() { print(\"shared\"); print(\"zero\"); }",
            "fn _write(p: Pair) -> i64 { print(\"write\"); p.a + middle(p.b) }",
            "fn last(n: i64) -> i64 { print(\"last\"); print(\"shared\"); n }",
            "fn middle(n: i64) -> i64 { print(\"middle\"); n * 10 }",
        ];
        // The numbers of the items in each file.
        let program = |files: &[(&str, &[usize])]| {
            let texts = files.iter().map(|(path, of)| (*path, of.iter().map(|&i| items[i]).collect::<Vec<_>>().join("\n")));
            let texts: Vec<_> = texts.collect();
            linked(&texts.iter().map(|(path, text)| (*path, text.as_str())).collect::<Vec<_>>())
        };
        let bytes = program(&[("a.rok", &[0, 1, 2, 3, 4, 5])]);
        assert_eq!(execute(&bytes, Writes::ALL, |_, _| ()), ended("main\nshared\nzero\nwrite\nmiddle\nlast\nshared\n", "", How::Exit(24)));
        for files in [
            &[("a.rok", &[5, 4, 3, 2, 1, 0][..])][..],
            &[("renamed/z.rok", &[0, 1, 2, 3, 4, 5])],
            &[("a.rok", &[0, 1, 2, 3, 4]), ("b.rok", &[5])],
            &[("a.rok", &[5]), ("b.rok", &[0, 1, 2, 3, 4])],
            &[("a.rok", &[4]), ("b/c.rok", &[2, 0]), ("d.rok", &[]), ("e.rok", &[3, 1, 5])],
        ] {
            assert!(program(files) == bytes, "{files:?}");
        }
    }

    #[test]
    fn what_cannot_be_built_is_said_at_its_place() {
        let of = |text: &str| {
            let d = dir("programs-wrong", &[("a.rok", text)]);
            let out = Command::new(env!("CARGO_BIN_EXE_rok")).args(["check", "a.rok"]).current_dir(&d).output().unwrap();
            (out.status.code(), String::from_utf8(out.stderr).unwrap())
        };
        for (text, says) in [
            ("fn main() { f(1); }", "a.rok:1:13: error[R0101]: unknown function `f`"),
            ("fn main() -> bool { true }", "error[R0219]: "),
            ("fn main() { let x: i64; print_i64(x); }", "a.rok:1:35: error[R0303]: `x` has no value yet"),
            ("fn f(x: &i64) { *x = 1; }", "error[R0302]: this is behind a `&`"),
            ("fn f() {}\nfn f() {}", "a.rok:2:4: error[R0103]: "),
            ("fn g(x: u64) {}\nfn f() { let a = 1; g(a); }", "\nfix: write `1u64`\n"),
        ] {
            let (code, stderr) = of(text);
            assert!(code == Some(3) && stderr.contains(says), "{text}: {code:?} {stderr}");
        }
        assert_eq!(of("fn f() -> i64 { 1 }"), (Some(0), String::new()), "a check needs no `main`");
        let mut program = Program::new();
        program.add(Path::new("a.rok"), "fn f() {}".into());
        assert!(matches!(link(program.view(), "a"), Err(NoProgram::NoMain)));
    }

    /// Wrong uses of values and references. Nothing is lowered, built or run.
    #[test]
    fn what_borrow_checking_refuses_stops_every_command() {
        for (name, text, says) in [
            (
                "mut",
                "fn main() { let x = 1; x = 2; print_i64(x); }",
                &["a.rok:1:24: error[R0301]: `x` isn't `mut`", "\nfix: write `mut x`\n"][..],
            ),
            (
                "moved",
                "struct Big { a: [i64; 9] }\nfn eat(b: Big) { print_i64(b.a[0]); }\nfn main() { let b = Big { a: [1; 9] }; eat(b); eat(b); }",
                &["a.rok:3:52: error[R0304]: `b` was moved", "it is moved here", "\nfix: write `b.copy()`\n"],
            ),
            (
                "twice",
                "fn f(a: &mut i64, b: &mut i64) { *a = *b; }\nfn main() { let mut x = 1; f(&mut x, &mut x); }",
                &["a.rok:2:38: error[R0306]: `x` is borrowed as `&mut`", "the reference is made here"],
            ),
        ] {
            let d = dir(&format!("programs-borrows-{name}"), &[("a.rok", text)]);
            for command in ["check", "build", "run"] {
                let out = Command::new(env!("CARGO_BIN_EXE_rok")).args([command, "a.rok"]).current_dir(&d).output().unwrap();
                let stderr = String::from_utf8(out.stderr).unwrap();
                assert_eq!((out.status.code(), out.stdout.as_slice()), (Some(3), &b""[..]), "{command} {name}: {stderr}");
                assert_eq!(stderr.matches("error[").count(), 1, "{stderr}");
                for part in says {
                    assert!(stderr.contains(part), "{command} {name}, {part}: {stderr}");
                }
            }
            assert_eq!(fs::read_dir(&d).unwrap().count(), 1, "nothing is built");
        }
    }

    /// What isn't built yet is one error, and what it may define isn't called unknown.
    #[test]
    fn a_form_that_is_not_built_yet_is_the_only_error() {
        let program = "enum  Color { Red }\nfn paint(c: Color) -> i64 { 1 }\nfn main() { paint(Color.Red); }\n";
        for (name, text, at) in [("item", program, "1:1"), ("text", "fn  main() { let a = 1; print(f\"{a}\"); }\n", "1:31")] {
            let d = dir(&format!("programs-not-built-{name}"), &[("a.rok", text)]);
            let file = d.join("a.rok");
            // What is read already can be formatted: an enum is, and a string with values isn't.
            let formats = name == "item";
            for command in ["check", "fmt", "build", "run"].into_iter().filter(|&c| !(formats && c == "fmt")) {
                let (code, out, stderr) = rok(&[command, file.to_str().unwrap()]);
                assert_eq!((code, out.as_str()), (Some(3), ""), "{command}: {stderr}");
                assert!(stderr.starts_with(&format!("{}:{at}: error[R0060]: not built yet", file.display())), "{command}: {stderr}");
                assert_eq!(stderr.matches("error[").count(), 1, "{command}: {stderr}");
                // And it says that this isn't all that may be wrong. `rok fmt` never looks at names.
                let last = format!("rok {command}: names and types were not checked: a part of the program isn't built yet\n");
                assert_eq!(stderr.ends_with(&last), command != "fmt", "{command}: {stderr}");
            }
            assert_eq!(fs::read_to_string(&file).unwrap(), text);
            if formats {
                assert_eq!(rok(&["fmt", file.to_str().unwrap()]).0, Some(0));
                assert!(fs::read_to_string(&file).unwrap().starts_with("enum Color {\n    Red,\n}\n\nfn paint"));
            }
        }
    }

    /// In no file: what a name means there may change once the form is built.
    #[test]
    fn nothing_is_fixed_while_a_form_is_not_built_yet() {
        let wrong = "fn main() {\n    let a = 1;\n    a = 2;\n    print_i64(a);\n}\n";
        for (name, other, exit, after) in
            [("yes", "enum E { A }\n", 3, wrong.to_string()), ("no", "struct E { a: i64 }\n", 0, wrong.replace("let a", "let mut a"))]
        {
            let d = dir(&format!("programs-not-built-fix-{name}"), &[("a.rok", wrong), ("b.rok", other)]);
            let (code, _, stderr) = rok(&["fix", d.to_str().unwrap()]);
            assert_eq!((code, fs::read_to_string(d.join("a.rok")).unwrap()), (Some(exit), after), "{stderr}");
        }
    }

    /// A text-direction character makes code look other than it is. In a comment it is no part of any definition, so only the
    /// file's own parse knows of it.
    #[test]
    fn a_syntax_error_in_a_comment_stops_every_command() {
        let inside = "fn main() {\n    print(\"a\"); // \u{202e}\n}\n";
        for (name, text) in [("inside", inside), ("between", "/* \u{2066} */\nfn main() {}\n")] {
            let d = dir(&format!("programs-comment-{name}"), &[("a.rok", text)]);
            for command in ["check", "build", "run"] {
                let out = Command::new(env!("CARGO_BIN_EXE_rok")).args([command, "a.rok"]).current_dir(&d).output().unwrap();
                let stderr = String::from_utf8(out.stderr).unwrap();
                assert_eq!((out.status.code(), out.stdout.as_slice()), (Some(3), &b""[..]), "{command} {name}: {stderr}");
                assert!(stderr.starts_with("a.rok:") && stderr.contains(": error[R0004]: "), "{stderr}");
            }
            assert_eq!(fs::read_dir(&d).unwrap().count(), 1, "nothing is built");
        }
    }

    /// The files are one program: a name of one is there in the other, but only if both could be read.
    #[test]
    fn a_name_in_a_file_that_cannot_be_read_is_not_called_unknown() {
        let d = dir("programs-two", &[("a.rok", "fn main() { b(); }"), ("b.rok", "fn b() {}")]);
        let path = |name: &str| d.join(name).to_str().unwrap().to_string();
        assert_eq!(rok(&["check", &path("a.rok"), &path("b.rok")]), (Some(0), String::new(), String::new()));
        assert!(rok(&["check", &path("a.rok")]).2.contains("unknown function `b`"));
        let (code, _, stderr) = rok(&["check", &path("a.rok"), &path("c.rok")]);
        assert!(code == Some(4) && !stderr.contains("unknown"), "{stderr}");
    }

    #[test]
    fn errors_leave_nothing_behind() {
        let d = dir("programs-errors", &[("bad.rok", "fn main() { x }"), ("none.rok", "fn f() {}"), ("ok.rok", "fn main() {}")]);
        let run = |args: &[&str]| {
            let out = Command::new(env!("CARGO_BIN_EXE_rok")).args(args).current_dir(&d).env("TMPDIR", &d).output().unwrap();
            (out.status.code(), String::from_utf8(out.stdout).unwrap(), String::from_utf8(out.stderr).unwrap())
        };
        for command in ["build", "run"] {
            let (code, stdout, stderr) = run(&[command, "bad.rok"]);
            assert_eq!((code, stdout.as_str()), (Some(3), ""), "{stderr}");
            assert!(stderr.starts_with("bad.rok:1:13: error[R0101]: "), "{stderr}");
            assert_eq!(run(&[command, "missing.rok"]).0, Some(4));
            if ON_A_MAC {
                let says = format!("rok {command}: none.rok: there is no function `main` here to start in\n");
                assert_eq!(run(&[command, "none.rok"]), (Some(3), String::new(), says));
            } else if RELEASE_HERE {
                let says = format!(
                    "rok {command}: rok can't make dev builds on this system yet, only on macOS on Apple silicon: `--release` makes a release build here\n"
                );
                assert_eq!(run(&[command, "ok.rok"]), (Some(5), String::new(), says));
            } else {
                let says = format!("rok {command}: rok can't build programs on this system yet, only on macOS on Apple silicon\n");
                assert_eq!(run(&[command, "ok.rok"]), (Some(5), String::new(), says));
            }
        }
        assert_eq!(run(&["build"]).0, Some(2));
        assert_eq!(fs::read_dir(&d).unwrap().count(), 3, "no build folder, and no file of `run`");
    }

    #[cfg(unix)]
    mod mac {
        use std::cell::RefCell;
        use std::collections::BTreeSet;
        use std::fs::{self, Permissions};
        use std::io::{BufRead as _, BufReader, Read as _, Write as _};
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};
        use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
        use std::path::{Path, PathBuf};
        use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Output, Stdio};
        use std::time::{Duration, Instant};

        use super::{BOUNDS, DEBUG, FLOOD, OVERFLOW, all, dir};

        const TRAPPED: Option<i32> = Some(128 + 5);

        /// A folder with files, and an empty one for what `rok run` needs in passing.
        /// And the programs that `running` saw.
        struct Folder(PathBuf, RefCell<BTreeSet<u32>>);

        impl Folder {
            fn new(name: &str, files: &[(&str, &str)]) -> Folder {
                let d = dir(name, files);
                fs::create_dir(d.join("tmp")).unwrap();
                Folder(d, RefCell::default())
            }

            fn command(&self, program: impl AsRef<Path>) -> Command {
                let mut command = Command::new(program.as_ref());
                command.current_dir(&self.0).env("TMPDIR", self.0.join("tmp"));
                command
            }

            fn rok(&self, args: &[&str]) -> Output {
                let out = self.command(env!("CARGO_BIN_EXE_rok")).args(args).output().unwrap();
                assert_eq!(fs::read_dir(self.0.join("tmp")).unwrap().count(), 0, "{args:?} left something");
                out
            }

            fn built(&self, name: &str) -> PathBuf {
                let path = self.0.join("build").join(name);
                assert_eq!(said(&self.rok(&["build", &format!("{name}.rok")])), (Some(0), format!("build/{name}\n"), String::new()));
                path
            }
        }

        fn said(out: &Output) -> (Option<i32>, String, String) {
            let text = |b: &[u8]| String::from_utf8(b.to_vec()).unwrap();
            (out.status.code(), text(&out.stdout), text(&out.stderr))
        }

        #[test]
        #[cfg_attr(
            not(all(target_os = "macos", target_arch = "aarch64")),
            ignore = "needs macOS on Apple silicon: it runs the linked file"
        )]
        fn programs_build_and_run_on_macos() {
            for (name, text, output, code) in all() {
                let d = Folder::new(&format!("mac-{name}"), &[(&format!("{name}.rok"), &text)]);
                let expected = (Some(code), output, String::new());
                assert_eq!(said(&d.rok(&["run", &format!("{name}.rok"), "--", "an argument"])), expected, "{name}");
                assert!(!d.0.join("build").exists(), "`run` leaves nothing there");
                let path = d.built(name);
                assert_eq!(said(&d.command(&path).output().unwrap()), expected, "{name}");
                assert!(Command::new("codesign").args(["--verify", "--strict"]).arg(&path).status().unwrap().success());
                assert_eq!(fs::read_to_string(d.0.join("build/.gitignore")).unwrap(), "*\n");

                // The same again is the same file, so macOS doesn't look at it anew.
                let before = fs::metadata(&path).unwrap();
                d.built(name);
                assert_eq!(fs::metadata(&path).unwrap().ino(), before.ino());
                // Unless it can't be run any more, or isn't the same.
                fs::set_permissions(&path, Permissions::from_mode(0o644)).unwrap();
                d.built(name);
                fs::write(&path, "other").unwrap();
                d.built(name);
                assert_eq!(said(&d.command(&path).output().unwrap()), expected, "{name}");
            }
        }

        #[test]
        #[cfg_attr(
            not(all(target_os = "macos", target_arch = "aarch64")),
            ignore = "needs macOS on Apple silicon: it runs the linked file"
        )]
        fn a_stopped_program_says_where_on_macos() {
            let files = [("bounds.rok", BOUNDS), ("flood.rok", FLOOD), ("overflow.rok", OVERFLOW), ("shown.rok", DEBUG)];
            let d = Folder::new("mac-stopped", &files);
            let (code, stdout, stderr) = said(&d.rok(&["run", "bounds.rok"]));
            assert_eq!((code, stdout), (TRAPPED, "7\n".repeat(10)));
            assert_eq!(
                stderr,
                "bounds.rok:3:5: error: the program stopped in `at`: index out of bounds\n3 |     items[i]\n  |     ^^^^^^^^\n"
            );
            // However much it wrote before.
            let stderr = said(&d.rok(&["run", "flood.rok"])).2;
            let (shown, why) = stderr.split_at(stderr.find("flood.rok:5:11: error: ").unwrap());
            assert!(shown.lines().count() == 5000 && shown.ends_with("flood.rok:3:22: debug: 4999\n"));
            assert!(why.starts_with("flood.rok:5:11: error: the program stopped in `main`: integer overflow\n"), "{why}");
            let json = said(&d.rok(&["run", "--json", "flood.rok"])).1;
            for part in [r#""line":5,"column":11}"#, "the program stopped in `main`: integer overflow", r#""program_exit":133,"#] {
                assert!(json.contains(part), "{part} is not in {json}");
            }
            assert!(!json.contains(r#""output_omitted":0"#));
            let json = said(&d.rok(&["run", "--json", "overflow.rok"])).1;
            for part in
                [r#""exit":133,"#, r#""line":1,"column":63}"#, r#""program_exit":133,"stdout":"é\n","stderr":"panic: integer overflow"#]
            {
                assert!(json.contains(part), "{part} is not in {json}");
            }
            // `rok run` puts the place in front of what `debug` shows.
            let shown = "shown.rok:6:5: debug: é: 1\n2\nshown.rok:2:5: debug: 18446744073709551615\nshown.rok:2:5: debug: 7\nshown.rok:9:5: debug: true\n";
            assert_eq!(said(&d.rok(&["run", "shown.rok"])), (Some(3), "é\n".into(), shown.into()));
            // Nobody reads that any more: rok still does, so the program goes on.
            let (reader, writer) = std::io::pipe().unwrap();
            drop(reader);
            let unseen = d.command(env!("CARGO_BIN_EXE_rok")).args(["run", "shown.rok"]).stderr(writer).output().unwrap();
            assert_eq!(said(&unseen), (Some(3), "é\n".into(), String::new()));
            let json = said(&d.rok(&["run", "--json", "shown.rok"])).1;
            assert!(json.contains(&format!("\"stderr\":\"{}\"", shown.replace('\n', "\\n"))), "{json}");
            let stderr = said(&d.command(d.built("shown")).output().unwrap()).2;
            assert!(stderr.starts_with("debug at node ") && stderr.contains(" of rok._show: 18446744073709551615\n"), "{stderr}");
            // By itself it knows the function, and a number that only rok can look up.
            let alone = d.command(d.built("bounds")).output().unwrap();
            assert_eq!(alone.status.signal(), Some(5));
            let stderr = String::from_utf8(alone.stderr).unwrap();
            assert!(stderr.starts_with("panic: index out of bounds at node ") && stderr.ends_with(" of at\n"), "{stderr}");
        }

        #[test]
        #[cfg_attr(
            not(all(target_os = "macos", target_arch = "aarch64")),
            ignore = "needs macOS on Apple silicon: it runs the linked file"
        )]
        fn a_program_that_a_signal_ends_counts_as_in_a_shell_on_macos() {
            let forever = "fn main() { loop { print(\"y\"); } }";
            let deep = "fn f(n: i64) -> i64 { f(n + 1) + 1 }\nfn main() -> i64 { f(1) }";
            let d = Folder::new("mac-signals", &[("deep.rok", deep), ("forever.rok", forever)]);
            let (code, _, stderr) = said(&d.rok(&["run", "deep.rok"]));
            assert!(
                matches!(code, Some(138 | 139)) && stderr.starts_with("rok run: the program was ended by signal 1"),
                "{code:?} {stderr}"
            );
            // `rok run forever.rok | head -1`
            let mut run = d.command(env!("CARGO_BIN_EXE_rok"));
            let mut run = run.args(["run", "forever.rok"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
            let mut line = String::new();
            BufReader::new(run.stdout.take().unwrap()).read_line(&mut line).unwrap();
            assert_eq!((line.as_str(), said(&run.wait_with_output().unwrap())), ("y\n", (Some(128 + 13), String::new(), String::new())));
        }

        /// Ends a process even if a test fails: a program that loops would go on for ever, and hold the test's own output open.
        struct Guard(Child);

        impl Drop for Guard {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }

        impl Guard {
            /// How it ended. With a limit: a test that hangs is killed from outside, and then no guard ends anything.
            fn ended(&mut self) -> ExitStatus {
                let mut status = None;
                until("the process ends", || {
                    status = self.0.try_wait().unwrap();
                    status.is_some()
                });
                status.unwrap()
            }
        }

        /// If a test fails before rok has ended its program, nobody else would: it would go on for ever, and the next run of the
        /// test would take it for its own. Only those are killed that the test saw and that are still its own.
        impl Drop for Folder {
            fn drop(&mut self) {
                let seen = self.1.take();
                if seen.is_empty() {
                    return;
                }
                for (id, _) in self.programs().into_iter().filter(|p| seen.contains(&p.0)) {
                    let _ = Command::new("/bin/kill").args(["-9", &id.to_string()]).status();
                }
            }
        }

        /// Waits for something that another process does.
        fn until(what: &str, mut so: impl FnMut() -> bool) {
            let start = Instant::now();
            while !so() {
                assert!(start.elapsed() < Duration::from_secs(20), "waited too long until {what}");
            }
        }

        const LOOPS: &str = "fn main() { print(\"up\"); loop {} }";

        impl Folder {
            /// The process groups of the programs of this test that `rok run` started.
            fn running(&self) -> Vec<u32> {
                let programs = self.programs();
                self.1.borrow_mut().extend(programs.iter().map(|p| p.0));
                programs.iter().map(|p| p.1).collect()
            }

            /// Their process ids and groups.
            fn programs(&self) -> Vec<(u32, u32)> {
                let out = Command::new("ps").args(["-axww", "-o", "pid=,pgid=,command="]).output().unwrap();
                let list = String::from_utf8_lossy(&out.stdout).into_owned();
                // The rest of the path is the folder that rok makes.
                let path = self.0.join("tmp/rok-run-").to_str().unwrap().to_owned();
                let ours = list.lines().filter(|line| line.contains(&path)).map(|line| {
                    let mut words = line.split_whitespace();
                    [(); 2].map(|()| words.next().unwrap().parse().unwrap())
                });
                ours.map(|[id, group]| (id, group)).collect()
            }

            fn until_running(&self) {
                until("the program runs", || !self.running().is_empty());
            }

            /// A server with a call of `run` on `loops.rok`, whose program runs.
            fn server(&self) -> (Guard, ChildStdin, BufReader<ChildStdout>) {
                let mut server = self.command(env!("CARGO_BIN_EXE_rok"));
                let mut server = Guard(server.arg("mcp").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap());
                let mut input = server.0.stdin.take().unwrap();
                let hello = r#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{}}"#;
                writeln!(input, "{hello}\n{}", run_call(1, "loops.rok")).unwrap();
                let mut output = BufReader::new(server.0.stdout.take().unwrap());
                output.read_line(&mut String::new()).unwrap();
                self.until_running();
                (server, input, output)
            }
        }

        fn run_call(id: usize, file: &str) -> String {
            format!(
                r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"run","arguments":{{"paths":["{file}"],"timeout":600}}}}}}"#
            )
        }

        /// The call never ends by itself, and its answer is never sent.
        #[test]
        #[cfg_attr(
            not(all(target_os = "macos", target_arch = "aarch64")),
            ignore = "needs macOS on Apple silicon: it runs the linked file"
        )]
        fn a_cancelled_call_ends_its_program_on_macos() {
            let d = Folder::new("mac-cancel", &[("loops.rok", LOOPS), ("one.rok", "fn main() { print(\"1\"); }")]);
            let (mut server, mut input, mut output) = d.server();
            let cancel = r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":1}}"#;
            writeln!(input, "{cancel}\n{}", run_call(2, "one.rok")).unwrap();
            let mut line = String::new();
            output.read_line(&mut line).unwrap();
            // What the program wrote is in the answer, and not among the server's own messages.
            assert!(line.contains(r#""id":2,"#) && line.contains(r#""program_exit":0,"stdout":"1\n""#), "{line}");
            assert_eq!(d.running(), []);
            drop(input);
            assert!(server.ended().success());
        }

        #[test]
        #[cfg_attr(
            not(all(target_os = "macos", target_arch = "aarch64")),
            ignore = "needs macOS on Apple silicon: it runs the linked file"
        )]
        fn the_end_of_the_input_ends_a_program_on_macos() {
            let d = Folder::new("mac-gone", &[("loops.rok", LOOPS)]);
            let (mut server, mut input, mut output) = d.server();
            // Read before the end, and never started.
            writeln!(input, "{}", run_call(2, "loops.rok")).unwrap();
            drop(input);
            let mut rest = String::new();
            output.read_to_string(&mut rest).unwrap();
            assert!(server.ended().success());
            assert_eq!(d.running(), []);
            let lines: Vec<_> = rest.lines().collect();
            assert_eq!(lines.len(), 2, "{rest}");
            assert!(lines[0].contains("stopped, as the client has gone") && lines[0].contains(r#""timed_out":false"#), "{rest}");
            assert!(lines[1].contains("the client has gone, so the program isn't started"), "{rest}");
        }

        #[test]
        #[cfg_attr(
            not(all(target_os = "macos", target_arch = "aarch64")),
            ignore = "needs macOS on Apple silicon: it runs the linked file"
        )]
        fn a_program_ends_at_its_time_limit_on_macos() {
            let d = Folder::new("mac-limit", &[("loops.rok", LOOPS)]);
            let json = said(&d.rok(&["run", "--json", "--timeout", "1", "loops.rok"])).1;
            for part in [r#""exit":137,"#, r#""program_exit":137,"stdout":"up\n""#, r#""timed_out":true"#, "still ran after 1 s"] {
                assert!(json.contains(part), "{part} is not in {json}");
            }
            assert_eq!(d.running(), []);
            let text = said(&d.rok(&["run", "--timeout", "1", "loops.rok"]));
            let says = "rok run: the program was stopped, as it still ran after 1 s: `timeout` gives it longer\n";
            assert_eq!(text, (Some(137), "up\n".into(), says.into()));
            assert_eq!(d.running(), []);
            // Without being asked for, there is one only where nobody can press Ctrl-C.
            assert!(said(&d.rok(&["help", "run"])).1.contains("By default 30 with `--json`"));
        }

        /// To rok's own process, as a client or `kill` does. Rok ends as if it had never caught the signal.
        #[test]
        #[cfg_attr(
            not(all(target_os = "macos", target_arch = "aarch64")),
            ignore = "needs macOS on Apple silicon: it runs the linked file"
        )]
        fn a_signal_that_ends_rok_ends_the_program_on_macos() {
            let d = Folder::new("mac-passed-on", &[("loops.rok", LOOPS)]);
            let send = |signal: i32, to: &Guard| {
                let sent = Command::new("/bin/kill").args([format!("-{signal}"), to.0.id().to_string()]).status().unwrap();
                assert!(sent.success());
            };
            for signal in [1, 2, 3, 15] {
                for json in [false, true] {
                    let mut run = d.command(env!("CARGO_BIN_EXE_rok"));
                    run.args(["run", "loops.rok"]).args(json.then_some("--json")).stdout(Stdio::null()).stderr(Stdio::null());
                    // A group of its own, as a terminal gives a command.
                    let mut run = Guard(run.process_group(0).spawn().unwrap());
                    d.until_running();
                    // Ctrl-C and the terminal's input are for one group: the program is in it if it has the terminal.
                    assert_eq!(d.running() == [run.0.id()], !json);
                    send(signal, &run);
                    assert_eq!(run.ended().signal(), Some(signal), "json: {json}");
                    assert_eq!(d.running(), [], "{signal}, json: {json}");
                }
                let (mut server, _input, _output) = d.server();
                send(signal, &server);
                assert_eq!(server.ended().signal(), Some(signal));
                assert_eq!(d.running(), [], "{signal}, mcp");
            }
            // Between two calls, too.
            fs::write(d.0.join("loops.rok"), "fn main() {}").unwrap();
            let mut server = d.command(env!("CARGO_BIN_EXE_rok"));
            let mut server = Guard(server.arg("mcp").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap());
            let hello = r#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{}}"#;
            writeln!(server.0.stdin.as_mut().unwrap(), "{hello}\n{}", run_call(1, "loops.rok")).unwrap();
            let mut output = BufReader::new(server.0.stdout.take().unwrap());
            (0..2).for_each(|_| _ = output.read_line(&mut String::new()).unwrap());
            send(15, &server);
            assert_eq!(server.ended().signal(), Some(15));
        }

        #[test]
        #[cfg_attr(
            not(all(target_os = "macos", target_arch = "aarch64")),
            ignore = "needs macOS on Apple silicon: it runs the linked file"
        )]
        fn a_number_that_is_no_exit_code_stops_the_program_on_macos() {
            // One number: each stop is a crash report, and the emulator runs the others.
            let text = "fn main() -> i64 {\n    print(\"a\");\n    256\n}\n";
            let d = Folder::new("mac-number", &[("n.rok", text)]);
            let (code, stdout, stderr) = said(&d.rok(&["run", "n.rok"]));
            assert_eq!((code, stdout.as_str()), (TRAPPED, "a\n"));
            let says = "n.rok:1:4: error: the program stopped in `main`: `main` returned a number that is no exit code (0 to 255)\n";
            assert!(stderr.starts_with(says), "{stderr}");
            let alone = d.command(d.built("n")).output().unwrap();
            assert_eq!((alone.status.signal(), alone.stdout.as_slice()), (Some(5), &b"a\n"[..]));
            let stderr = String::from_utf8(alone.stderr).unwrap();
            assert!(stderr.starts_with("panic: `main` returned a number that is no exit code (0 to 255) at node "), "{stderr}");
        }

        #[test]
        #[cfg_attr(
            not(all(target_os = "macos", target_arch = "aarch64")),
            ignore = "needs macOS on Apple silicon: it runs the linked file"
        )]
        fn a_build_replaces_what_is_there_and_follows_nothing_on_macos() {
            let old = "fn main() { print(\"old\"); loop {} }";
            let d = Folder::new("mac-replace", &[("a.rok", old), ("precious", "precious"), ("..rok", "fn main() {}")]);
            let path = d.built("a");
            // It is replaced while it runs, and goes on.
            let mut running = Guard(d.command(&path).stdout(Stdio::piped()).spawn().unwrap());
            let mut line = String::new();
            BufReader::new(running.0.stdout.take().unwrap()).read_line(&mut line).unwrap();
            fs::write(d.0.join("a.rok"), "fn main() { print(\"new\"); }").unwrap();
            d.built("a");
            let new = said(&d.command(&path).output().unwrap());
            assert_eq!(running.0.try_wait().unwrap(), None, "the old program still runs");
            drop(running);
            assert_eq!((line.as_str(), new), ("old\n", (Some(0), "new\n".into(), String::new())));

            // A symlink is replaced, whether it leads to a file, to nothing or to the same program.
            fs::copy(&path, d.0.join("same")).unwrap();
            for target in ["../precious", "../missing", "../same"] {
                fs::remove_file(&path).unwrap();
                symlink(target, &path).unwrap();
                d.built("a");
                assert!(!path.is_symlink(), "{target}");
            }
            assert_eq!(fs::read_to_string(d.0.join("precious")).unwrap(), "precious");
            assert!(!d.0.join("missing").exists());

            // After an error the old program is still there.
            fs::write(d.0.join("a.rok"), "fn main() { x }").unwrap();
            assert_eq!(d.rok(&["build", "a.rok"]).status.code(), Some(3));
            assert_eq!(said(&d.command(&path).output().unwrap()).1, "new\n");
            fs::write(d.0.join("a.rok"), "fn main() {}").unwrap();

            // Never one of its own files.
            for args in [["build", "a.rok", "-o", "a.rok"], ["build", "a.rok", "-o", "./build/../a.rok"]] {
                let (code, _, stderr) = said(&d.rok(&args));
                assert!(code == Some(2) && stderr.contains("is a file of the program"), "{stderr}");
            }
            assert_eq!(fs::read_to_string(d.0.join("a.rok")).unwrap(), "fn main() {}");

            // Nor any other rok file, there or not.
            for output in ["other.rok", "none.ROK"] {
                fs::write(d.0.join("other.rok"), "mine").unwrap();
                let (code, _, stderr) = said(&d.rok(&["build", "a.rok", "-o", output]));
                assert!(code == Some(2) && stderr.contains("can't have the name of a rok file"), "{stderr}");
            }
            assert_eq!(fs::read_to_string(d.0.join("other.rok")).unwrap(), "mine");
            assert!(!d.0.join("none.ROK").exists());

            // A path that gives no name: `run` needs none.
            let (code, _, stderr) = said(&d.rok(&["build", "..rok"]));
            assert!(code == Some(2) && stderr.contains("give one with --output"), "{stderr}");
            assert_eq!(d.rok(&["build", "..rok", "-o", "named"]).status.code(), Some(0));
            assert_eq!(d.rok(&["run", "..rok"]).status.code(), Some(0));
        }

        #[test]
        #[cfg_attr(
            not(all(target_os = "macos", target_arch = "aarch64")),
            ignore = "needs macOS on Apple silicon: it runs the linked file"
        )]
        fn a_program_that_cannot_be_written_is_an_error_on_macos() {
            let d = Folder::new("mac-unwritable", &[("a.rok", "fn main() {}"), ("b.rok", "fn main() {}"), ("build/a/x", "")]);
            let (code, stdout, stderr) = said(&d.rok(&["build", "a.rok"]));
            assert_eq!((code, stdout.as_str()), (Some(4), ""));
            assert!(stderr.starts_with("rok build: build/a: "), "{stderr}");
            assert_eq!(fs::read_dir(d.0.join("build")).unwrap().count(), 1, "the draft is gone");
            let (code, _, stderr) = said(&d.rok(&["build", "a.rok", "-o", "no/such/a"]));
            assert!(code == Some(4) && stderr.contains("no/such/a: "), "{stderr}");

            fs::set_permissions(d.0.join("build"), Permissions::from_mode(0o555)).unwrap();
            // Root writes there all the same.
            let root = fs::write(d.0.join("build/probe"), "").is_ok();
            let (code, _, stderr) = said(&d.rok(&["build", "b.rok"]));
            fs::set_permissions(d.0.join("build"), Permissions::from_mode(0o755)).unwrap();
            assert!(root || code == Some(4) && stderr.starts_with("rok build: build/b: "), "{code:?} {stderr}");

            fs::remove_dir_all(d.0.join("build")).unwrap();
            fs::write(d.0.join("build"), "mine").unwrap();
            let (code, _, stderr) = said(&d.rok(&["build", "b.rok"]));
            assert!(code == Some(4) && stderr.contains("the build folder is a file"), "{stderr}");
            assert_eq!(fs::read_to_string(d.0.join("build")).unwrap(), "mine");
            // No folder for the program in passing.
            let mut run = d.command(env!("CARGO_BIN_EXE_rok"));
            let (code, _, stderr) = said(&run.args(["run", "b.rok"]).env("TMPDIR", d.0.join("nowhere")).output().unwrap());
            assert!(code == Some(4) && stderr.starts_with("rok run: no folder for the program: "), "{stderr}");
        }
    }

    /// Release builds (docs/cranelift.md): made only on x86-64 Linux, and refused plainly elsewhere.
    #[cfg(unix)]
    mod release {
        use std::fs;
        use std::os::unix::fs::{MetadataExt as _, symlink};
        use std::path::{Path, PathBuf};
        use std::process::{Command, Output};

        use super::{BOUNDS, OVERFLOW, RELEASE_HERE, all, dir};

        /// What a program that stopped itself ends with: `SIGTRAP`, as in a dev build.
        const TRAPPED: Option<i32> = Some(128 + 5);

        struct Folder(PathBuf);

        impl Folder {
            fn new(name: &str, files: &[(&str, &str)]) -> Folder {
                let d = dir(name, files);
                fs::create_dir(d.join("tmp")).unwrap();
                Folder(d)
            }

            fn command(&self, program: impl AsRef<Path>) -> Command {
                let mut command = Command::new(program.as_ref());
                command.current_dir(&self.0).env("TMPDIR", self.0.join("tmp"));
                command
            }

            fn rok(&self, args: &[&str]) -> (Option<i32>, String, String) {
                let out = self.command(env!("CARGO_BIN_EXE_rok")).args(args).output().unwrap();
                assert_eq!(fs::read_dir(self.0.join("tmp")).unwrap().count(), 0, "{args:?} left something");
                said(&out)
            }

            fn built(&self, name: &str) -> PathBuf {
                let said = self.rok(&["build", "--release", &format!("{name}.rok")]);
                assert_eq!(said, (Some(0), format!("build/{name}\n"), String::new()));
                self.0.join("build").join(name)
            }
        }

        fn said(out: &Output) -> (Option<i32>, String, String) {
            let text = |b: &[u8]| String::from_utf8(b.to_vec()).unwrap();
            (out.status.code(), text(&out.stdout), text(&out.stderr))
        }

        /// Runs on every system, so that the macOS job sees the refusal.
        #[test]
        fn a_release_build_is_made_only_where_it_can_be_on_macos() {
            let d = Folder::new("release-where", &[("a.rok", "fn main() { print(\"a\"); }"), ("bad.rok", "fn main() { x }")]);
            // An error in the code comes first, as without `--release`.
            assert_eq!(d.rok(&["build", "--release", "bad.rok"]).0, Some(3));
            for command in ["build", "run"] {
                let said = d.rok(&[command, "--release", "a.rok"]);
                if RELEASE_HERE {
                    let printed = if command == "run" { "a\n" } else { "build/a\n" };
                    assert_eq!(said, (Some(0), printed.into(), String::new()), "{command}");
                } else {
                    // Never a dev build instead.
                    let says = if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
                        format!("rok {command}: this rok was built without release builds: its Cargo feature `cranelift` was off\n")
                    } else {
                        format!("rok {command}: rok can't make release builds on this system yet, only on x86-64 Linux\n")
                    };
                    assert_eq!(said, (Some(5), String::new(), says), "{command}");
                    assert!(!d.0.join("build").exists());
                }
            }
        }

        #[test]
        #[cfg_attr(not(all(target_os = "linux", target_arch = "x86_64", feature = "cranelift")), ignore = "needs x86-64 Linux")]
        fn programs_build_and_run_in_a_release_build() {
            for (name, text, output, code) in all() {
                let d = Folder::new(&format!("release-{name}"), &[(&format!("{name}.rok"), &text)]);
                let expected = (Some(code), output, String::new());
                assert_eq!(d.rok(&["run", "--release", &format!("{name}.rok"), "--", "an argument"]), expected, "{name}");
                assert!(!d.0.join("build").exists(), "`run` leaves nothing there");
                let path = d.built(name);
                assert_eq!(said(&d.command(&path).output().unwrap()), expected, "{name}");
                // The same again is the same file.
                let before = fs::metadata(&path).unwrap();
                d.built(name);
                assert_eq!(fs::metadata(&path).unwrap().ino(), before.ino());
            }
            // With `--json` too.
            let d = Folder::new("release-json", &[("a.rok", "fn main() -> i64 { print(\"a\"); 3 }")]);
            let (code, json, _) = d.rok(&["run", "--release", "--json", "a.rok"]);
            assert_eq!(code, Some(3));
            assert!(json.contains(r#""program_exit":3,"stdout":"a\n","stderr":"""#), "{json}");
        }

        #[test]
        #[cfg_attr(not(all(target_os = "linux", target_arch = "x86_64", feature = "cranelift")), ignore = "needs x86-64 Linux")]
        fn a_stopped_release_program_says_where_and_overflow_wraps() {
            let d = Folder::new("release-stopped", &[("bounds.rok", BOUNDS), ("overflow.rok", OVERFLOW)]);
            let (code, stdout, stderr) = d.rok(&["run", "--release", "bounds.rok"]);
            assert_eq!((code, stdout), (TRAPPED, "7\n".repeat(10)));
            assert_eq!(
                stderr,
                "bounds.rok:3:5: error: the program stopped in `at`: index out of bounds\n3 |     items[i]\n  |     ^^^^^^^^\n"
            );
            // `big + 1` wraps in a release build, and the smallest number is no exit code.
            let (code, stdout, stderr) = d.rok(&["run", "--release", "overflow.rok"]);
            assert_eq!((code, stdout.as_str()), (TRAPPED, "é\n"));
            assert!(stderr.starts_with("overflow.rok:1:4: error: the program stopped in `main`: `main` returned a number"), "{stderr}");
            // By itself it knows the function, and a number that only rok can look up.
            let alone = said(&d.command(d.built("bounds")).output().unwrap());
            assert!(
                alone.0.is_none() && alone.2.starts_with("panic: index out of bounds at node ") && alone.2.ends_with(" of at\n"),
                "{alone:?}"
            );
        }

        #[test]
        #[cfg_attr(not(all(target_os = "linux", target_arch = "x86_64", feature = "cranelift")), ignore = "needs x86-64 Linux")]
        fn a_release_build_refuses_debug() {
            let text = "fn main() {\n    helper(3);\n}\n\nfn helper(n: i64) {\n    debug(n);\n}\n";
            let d = Folder::new("release-debug", &[("a.rok", text)]);
            for command in ["build", "run"] {
                let (code, stdout, stderr) = d.rok(&[command, "--release", "a.rok"]);
                assert_eq!((code, stdout.as_str()), (Some(3), ""), "{stderr}");
                assert!(stderr.starts_with("a.rok:5:4: error: ") && stderr.contains("a release build can't have a `debug`"), "{stderr}");
            }
            assert!(!d.0.join("build").exists());
        }

        #[test]
        #[cfg_attr(not(all(target_os = "linux", target_arch = "x86_64", feature = "cranelift")), ignore = "needs x86-64 Linux")]
        fn a_release_build_replaces_what_is_there_and_follows_nothing() {
            let d = Folder::new("release-replace", &[("a.rok", "fn main() { print(\"new\"); }"), ("precious", "precious")]);
            let path = d.built("a");
            fs::copy(&path, d.0.join("same")).unwrap();
            for target in ["../precious", "../missing", "../same"] {
                fs::remove_file(&path).unwrap();
                symlink(target, &path).unwrap();
                d.built("a");
                assert!(!path.is_symlink(), "{target}");
            }
            assert_eq!(fs::read_to_string(d.0.join("precious")).unwrap(), "precious");
            assert!(!d.0.join("missing").exists());
            // After an error the old program is still there.
            fs::write(d.0.join("a.rok"), "fn main() { x }").unwrap();
            assert_eq!(d.rok(&["build", "--release", "a.rok"]).0, Some(3));
            assert_eq!(said(&d.command(&path).output().unwrap()).1, "new\n");
        }

        /// The bytes don't depend on the files' order, on which file a definition is in, or on its text's layout.
        #[test]
        #[cfg(feature = "cranelift")]
        fn the_same_definitions_give_the_same_release_build() {
            use super::{Program, faults};

            let linked = |files: &[(&str, &str)]| {
                let mut program = Program::new();
                for (path, text) in files {
                    program.add(Path::new(path), (*text).into());
                }
                let view = program.view();
                assert_eq!(faults(view, true), []);
                rok::cli::program::link_release(view).unwrap()
            };
            let (a, b) = (("a.rok", "fn main() { print(\"a\"); b(); }"), ("b.rok", "fn b() { print(\"b\"); print(\"a\"); }"));
            let bytes = linked(&[a, b]);
            assert_eq!(linked(&[b, a]), bytes);
            assert_eq!(linked(&[a, ("b.rok", "// b\nfn b() {\n    print(\"b\");\n    print(\"a\");\n}\n")]), bytes);
            assert_eq!(linked(&[("one.rok", "fn b() { print(\"b\"); print(\"a\"); }\nfn main() { print(\"a\"); b(); }")]), bytes);
            assert_ne!(linked(&[a, ("b.rok", "fn b() { print(\"c\"); }")]), bytes);
        }
    }
}
