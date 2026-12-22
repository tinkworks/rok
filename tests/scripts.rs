//! What the scripts that CI runs do when something is damaged or missing, with stand-ins for the programs they start: nothing
//! is downloaded.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn fresh_dir(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("scripts").join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("bin")).unwrap();
    dir
}

/// A program of this name that does `body` instead.
fn stand_in(dir: &Path, name: &str, body: &str) {
    let path = dir.join("bin").join(name);
    fs::write(&path, format!("#!/bin/bash\n{body}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn script(dir: &Path, name: &str) -> Command {
    let mut script = Command::new("/bin/bash");
    script.arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts").join(name));
    script.env("PATH", format!("{}:/usr/bin:/bin", dir.join("bin").display()));
    script
}

fn said(out: &Output) -> String {
    format!("{} {}{}", out.status, String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

/// Runs pinned-lean.sh, whose download works. What it does, and whether it downloaded.
fn pinned_lean(dir: &Path) -> (Output, bool) {
    stand_in(dir, "uname", "[[ $1 == -s ]] && echo Linux || echo x86_64");
    // Writes to what follows `-o`.
    let curl = r#"while [[ $1 != -o ]]; do echo "$1" >>"$ASKED"; shift; done; echo archive >"$2""#;
    stand_in(dir, "curl", curl);
    let wanted = "sed -n 's/.*Linux x86_64.*want=\\([0-9a-f]*\\).*/\\1/p' scripts/pinned-lean.sh";
    stand_in(dir, "sha256sum", &format!("echo \"$({wanted})  $1\""));
    let tar = r#"while [[ $1 != -C ]]; do shift; done; mkdir "$2/bin"; echo whole >"$2/bin/lean"; chmod +x "$2/bin/lean""#;
    stand_in(dir, "tar", tar);
    let asked = dir.join("asked");
    let _ = fs::remove_file(&asked);
    let out = script(dir, "pinned-lean.sh").env("PINNED_DIR", dir.join("tools")).env("ASKED", &asked).output().unwrap();
    if let Ok(options) = fs::read_to_string(&asked) {
        assert!(options.contains("--retry-all-errors\n"), "a download that was cut is tried again: {options}");
    }
    (out, asked.exists())
}

#[test]
fn pinned_lean_repairs_its_folder() {
    let dir = fresh_dir("pinned-lean");
    let run = |downloads: bool| {
        let (out, downloaded) = pinned_lean(&dir);
        assert!(out.status.success() && downloaded == downloads, "{downloaded} {}", said(&out));
        let lean = PathBuf::from(String::from_utf8(out.stdout).unwrap().trim());
        assert_eq!(fs::read_to_string(&lean).unwrap(), "whole\n");
        let home = lean.parent().unwrap().parent().unwrap().to_owned();
        assert_eq!(fs::read_dir(dir.join("tools")).unwrap().count(), 1, "only {} is left", home.display());
        assert_eq!(fs::read_dir(&home).unwrap().count(), 1, "nothing of a damaged one, and none inside the other");
        home
    };
    let home = run(true);
    run(false);
    fs::remove_file(home.join("bin/lean")).unwrap();
    fs::write(home.join("other"), "").unwrap();
    run(true);
    fs::remove_dir_all(&home).unwrap();
    std::os::unix::fs::symlink("nowhere", &home).unwrap();
    run(true);
}

#[test]
fn a_check_is_needed_when_ci_verdict_cant_say() {
    let dir = fresh_dir("needs-check");
    let output = dir.join("output");
    let answer = || {
        fs::write(&output, "").unwrap();
        let out =
            script(&dir, "needs-check.sh").arg("lean").env("GITHUB_EVENT_NAME", "pull_request").env("GITHUB_OUTPUT", &output).output();
        let out = out.unwrap();
        assert!(out.status.success(), "{}", said(&out));
        fs::read_to_string(&output).unwrap()
    };
    // Not installed, as when that step of CI failed.
    assert_eq!(answer(), "lean=true\n");
    stand_in(&dir, "ci-verdict", "exit 1");
    assert_eq!(answer(), "lean=true\n");
    stand_in(&dir, "ci-verdict", "echo \"${@: -1}=false\" >>\"$GITHUB_OUTPUT\"");
    assert_eq!(answer(), "lean=false\n");
}
