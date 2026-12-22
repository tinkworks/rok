//! Projects on the real file system: links, letter case, and what can't be read. The rules themselves are tested in
//! src/project/tests.rs.

#![cfg(unix)]

use std::fs;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

use rok::project::{Files, Project, Why, find};

/// A new folder with these files, empty but for `rok.toml`, and `.git` at its top: rok itself is not to be found above it.
fn scratch(name: &str, files: &[&str]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("project").join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join(".git")).unwrap();
    for file in files {
        let path = dir.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "").unwrap();
    }
    dir.canonicalize().unwrap()
}

fn all(files: &Files) -> Vec<&str> {
    files.all().collect()
}

#[test]
fn a_project_is_found_from_its_files_and_folders() {
    let dir = scratch("found", &["p/rok.toml", "p/src/main.rok", "p/src/a/b/c.rok", "alone/x.rok"]);
    let p = dir.join("p");
    for from in ["p", "p/rok.toml", "p/src", "p/src/a/b/c.rok", "p/src/a/../main.rok"] {
        assert_eq!(find(&dir.join(from)), Ok(Some(p.clone())), "{from}");
    }
    // Without a project, files are what they were (docs/cli.md).
    assert_eq!(find(&dir.join("alone/x.rok")), Ok(None));
    let missing = find(&p.join("src/none.rok")).unwrap_err();
    assert_eq!((missing.code, missing.at.path), (None, p.join("src/none.rok")));
    let project = Project::open(&p);
    assert_eq!((project.name(), project.problems.len()), (Some("p"), 0));
    assert_eq!(all(&project.files()), ["src/main.rok", "src/a/b/c.rok"]);
}

#[test]
fn links_in_a_project_are_not_followed_and_one_to_it_is() {
    let dir = scratch("links", &["p/rok.toml", "p/src/a.rok", "elsewhere/b.rok"]);
    let p = dir.join("p");
    symlink("..", p.join("src/circle")).unwrap();
    symlink("itself.rok", p.join("src/itself.rok")).unwrap();
    symlink("nowhere", p.join("src/nowhere")).unwrap();
    symlink("../../elsewhere/b.rok", p.join("src/b.rok")).unwrap();
    symlink("p", dir.join("alias")).unwrap();
    symlink("p/src/a.rok", dir.join("a.rok")).unwrap();
    let files = Project::open(&p).files();
    assert_eq!((all(&files), files.problems.len()), (vec!["src/a.rok"], 0));
    let links: Vec<_> = files.separate.iter().map(|s| (s.path.file_name().unwrap().to_str().unwrap(), s.why)).collect();
    assert_eq!(links, ["b.rok", "circle", "itself.rok", "nowhere"].map(|name| (name, Why::Link)));
    // From outside, a file belongs to where it really is.
    for from in ["alias", "alias/src/a.rok", "a.rok", "p/src/circle/src/circle"] {
        assert_eq!(find(&dir.join(from)), Ok(Some(p.clone())), "{from}");
    }
    assert_eq!(find(&p.join("src/b.rok")), Ok(None));
    assert_eq!(find(&p.join("src/itself.rok")).unwrap_err().code, None);
}

#[test]
fn a_linked_src_or_rok_toml_is_refused() {
    let dir = scratch("linked", &["p/rok.toml", "q/src/a.rok", "code/a.rok"]);
    symlink("../code", dir.join("p/src")).unwrap();
    symlink("../p/rok.toml", dir.join("q/rok.toml")).unwrap();
    let codes: Vec<_> = Project::open(&dir.join("p")).files().problems.iter().map(|p| p.code).collect();
    assert_eq!(codes, [Some("R1110")]);
    let q = Project::open(&dir.join("q"));
    assert!(q.problems[0].message.contains("symbolic link"), "{:?}", q.problems);
}

/// On a disk that ignores letter case, `Src` is found as `src`. That must not make a project of what is none elsewhere.
#[test]
fn letter_case_counts() {
    let dir = scratch("case", &["p/rok.toml", "p/Src/a.rok", "q/ROK.toml", "q/src/a.rok"]);
    let ignored = dir.join("p/src").exists();
    let codes: Vec<_> = Project::open(&dir.join("p")).files().problems.iter().map(|p| p.code).collect();
    assert_eq!(codes, [Some(if ignored { "R1107" } else { "R1110" })]);
    let q = find(&dir.join("q")).unwrap();
    assert_eq!(q.is_some(), ignored);
    if let Some(q) = q {
        assert_eq!(Project::open(&q).problems[0].code, Some("R1107"));
    }
}

#[test]
fn a_folder_that_cannot_be_read_is_an_error() {
    let dir = scratch("closed", &["rok.toml", "src/a.rok", "src/b/b.rok"]);
    let closed = dir.join("src/b");
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
    let as_root = fs::read_dir(&closed).is_ok();
    let files = Project::open(&dir).files();
    let inside = find(&closed.join("b.rok"));
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o755)).unwrap();
    if as_root {
        return;
    }
    assert_eq!((all(&files), files.complete), (vec!["src/a.rok"], false));
    assert_eq!((files.problems[0].code, files.problems[0].at.path.clone()), (None, closed));
    assert_eq!(inside.unwrap_err().code, None);
}

/// None of them is read to its end, nor waited for.
#[test]
fn a_rok_toml_that_is_no_small_file() {
    let dir = scratch("marker", &["large/a", "folder/rok.toml/a", "pipe/a"]);
    fs::File::create(dir.join("large/rok.toml")).unwrap().set_len(1 << 30).unwrap();
    assert!(Command::new("mkfifo").arg(dir.join("pipe/rok.toml")).status().unwrap().success());
    for (name, said) in [("large", "larger than 64 KiB"), ("folder", "a folder"), ("pipe", "something else")] {
        let folder = find(&dir.join(name)).unwrap().unwrap();
        assert_eq!(folder, dir.join(name));
        let problems = Project::open(&folder).problems;
        assert!(problems.len() == 1 && problems[0].message.contains(said), "{problems:?}");
    }
}
