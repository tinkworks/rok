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

/// Where `rok build` will put the program.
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

/// The commands as one table: `--json`, `rok check` and `rok mcp` (docs/cli.md).
mod table {
    use std::io::Write as _;
    use std::path::Path;
    use std::process::{Command, Stdio};

    use rok::cli::json::{Json, parse};
    use rok::cli::schema::validate;

    use super::{FORMATTED, UNFORMATTED, dir, rok};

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
        let d = dir("table-json", &[("ok.rok", FORMATTED), ("ugly.rok", UNFORMATTED), ("bad.rok", "fn f( {\n"), ("latin1.txt", "")]);
        std::fs::write(d.join("latin1.txt"), b"\xe9").unwrap();
        let file = |name: &str| d.join(name).to_str().unwrap().to_string();
        let (ok, ugly, bad, latin1, missing) =
            (&file("ok.rok"), &file("ugly.rok"), &file("bad.rok"), &file("latin1.txt"), &file("missing"));
        let cases: &[(&[&str], i32)] = &[
            (&["build", ok, "--output", missing], 5),
            (&["run", ok, "--", "x"], 5),
            (&["check", ok], 0),
            (&["check", ok, bad], 3),
            (&["check", bad, latin1], 4),
            (&["fmt", "--check", ok], 0),
            (&["fmt", "--check", ugly], 1),
            (&["fmt", ugly, bad], 3),
            (&["fmt", missing], 4),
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
            assert_eq!(at(&json, "diagnostics").as_array().unwrap().is_empty(), *exit < 2, "{json}");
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
        assert!(stderr.starts_with(&format!("{}:2:10: error: ", file.display())), "{stderr}");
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
        let bad = "fn f() { let = 1; }\n".repeat(150);
        let d = dir("table-many", &[("a.rok", &bad), ("b.rok", &bad)]);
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
        assert_eq!(readers, ["check", "help", "version"]);
    }

    #[test]
    fn what_is_not_built_yet_says_so() {
        for (args, name) in [(["build", "a.rok"], "build"), (["run", "a.rok"], "run")] {
            assert_eq!(rok(&args), (Some(5), String::new(), format!("rok {name}: not built yet\n")));
        }
        assert_eq!(rok(&["build"]).0, Some(2));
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
        for output in ["new", "new/deep/er", "./new/"] {
            let answers = mcp(&d.join("in"), &[], &[call(1, "build", &format!(r#"{{"paths":["a.rok"],"output":"{output}"}}"#))]);
            assert_eq!(at(&answers[0], "result.structuredContent.exit").to_string(), "5", "{output}");
        }
        // Told otherwise, it may.
        let answers = mcp(&d.join("in"), &["--root", ".."], &[call(1, "fmt", r#"{"paths":["out/b.rok"]}"#)]);
        assert_eq!(at(&answers[0], "result.structuredContent.changed").to_string(), r#"["out/b.rok"]"#);
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), FORMATTED);
    }
}
