//! The paths in `ci-verdict.toml` that run CI's `macos` job, and those that install an emulator for the arm64 Linux programs of
//! `tests/elf.rs`, hold every file the linker uses. Nothing else can tell: a change to a file that isn't listed would skip the
//! tests that run an executable.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// The files whose uses are followed.
const LINKER: [&str; 3] = ["src/artifact.rs", "src/link", "src/target.rs"];

#[test]
fn every_file_the_linker_uses_runs_both_checks() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let config = read(&root.join("ci-verdict.toml"));
    let checks = ["macos", "elf"].map(|check| (check, listed(&config, check)));
    let mut todo: Vec<_> = LINKER.iter().flat_map(|path| files(&root.join(path))).collect();
    let mut seen = BTreeSet::new();
    let mut missing = Vec::new();
    while let Some(file) = todo.pop() {
        if !seen.insert(file.clone()) {
            continue;
        }
        let name = file.strip_prefix(root).expect("a file of this repository").to_str().expect("UTF-8").replace('\\', "/");
        missing.extend(checks.iter().filter(|(_, listed)| !covers(listed, &name)).map(|(check, _)| format!("{name} in [check.{check}]")));
        for path in uses(&read(&file)) {
            let found = defined_in(&root.join("src"), &path);
            assert!(!found.is_empty(), "{}: can't find where `crate::{}` is defined", file.display(), path.join("::"));
            todo.extend(found);
        }
    }
    assert!(missing.is_empty(), "the linker uses files that ci-verdict.toml doesn't list: {missing:?}");
    assert!(seen.contains(&root.join("src/query/hash.rs")), "it names constants, through a re-export");
}

/// So a new test of ELF programs is listed too.
#[test]
fn every_file_that_names_the_elf_writer_runs_its_check() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let listed = listed(&read(&root.join("ci-verdict.toml")), "elf");
    let all = ["bench", "src", "tests"].iter().flat_map(|folder| files(&root.join(folder)));
    // This one only has such paths as text.
    let all = all.filter(|file| *file != root.join("tests/macos_paths.rs"));
    let naming: Vec<_> = all.filter(|file| names_the_elf_writer(&read(file))).collect();
    assert!(naming.contains(&root.join("tests/elf.rs")), "{naming:?}");
    for file in naming {
        let name = file.strip_prefix(root).expect("a file of this repository").to_str().expect("UTF-8").replace('\\', "/");
        assert!(covers(&listed, &name), "{name} uses the ELF writer: add it to [check.elf] in ci-verdict.toml");
    }
}

#[test]
fn the_elf_writer_is_found_in_every_form_of_its_path() {
    for text in [
        "use rok::link::elf::{X86_64_LINUX, link};",
        "use rok::link::{LinkError, elf::{AARCH64_LINUX, link}};",
        "use rok::{artifact::Artifacts, link::{self, elf}};",
        "use crate::{link::{elf as writer}};",
        "use rok :: { link :: { Image, elf } };",
        "let made = rok::link::elf::link(&stores);",
        "use super::{\n    // The linker.\n    link::{\n        Image, elf,\n    },\n};",
        // Whatever it takes from there may be the writer.
        "use rok::link::*;",
    ] {
        assert!(names_the_elf_writer(text), "{text}");
    }
    for text in ["use rok::link::{Image, macho};", "use rok::{link::Image, elf::X};", "// link::elf", "fn link() { elf(); }"] {
        assert!(!names_the_elf_writer(text), "{text}");
    }
}

#[test]
fn a_use_is_read_in_every_form() {
    let text = "use crate::a::{B, c::{self, D as E}, *};\n// crate::no\nlet x = crate::f::G::new();\nuse crate::{h, i::J};";
    let found: Vec<_> = uses(text).iter().map(|path| path.join("::")).collect();
    assert_eq!(found, ["a::B", "a::c::self", "a::c::D", "a::*", "f::G::new", "h", "i::J"]);
}

#[test]
fn a_path_is_covered_by_its_name_or_its_folder() {
    let config = "nothing = [\"**\"]\n[check.elf]\npaths = [\n    \"c\",\n]\n\n[check.macos]\ncontains = [\"x\"]\npaths = [\n    \"src/a.rs\",\n    \"src/b/**\",\n]\n";
    assert_eq!(listed(config, "elf"), ["c"]);
    let listed = listed(config, "macos");
    assert_eq!(listed, ["src/a.rs", "src/b/**"]);
    for (path, covered) in [("src/a.rs", true), ("src/b/c/d.rs", true), ("src/bc.rs", false), ("src/b.rs", false)] {
        assert_eq!(covers(&listed, path), covered, "{path}");
    }
}

/// `paths` of a check, one a line.
fn listed(config: &str, check: &str) -> Vec<String> {
    let (_, check) = config.split_once(&format!("\n[check.{check}]")).expect("the check");
    let check = check.split("\n[").next().unwrap_or_default();
    let (_, paths) = check.split_once("\npaths = [\n").expect("its paths, one a line");
    let (paths, _) = paths.split_once("\n]").expect("the end of its paths");
    paths.lines().filter_map(|line| line.trim().strip_prefix('"')?.strip_suffix("\",")).map(str::to_owned).collect()
}

fn covers(listed: &[String], path: &str) -> bool {
    listed.iter().any(|pattern| match pattern.strip_suffix("**") {
        Some(folder) => path.starts_with(folder),
        None => path == pattern,
    })
}

/// What follows each `crate::` outside line comments, with groups written out.
fn uses(text: &str) -> Vec<Vec<String>> {
    after(text, "crate")
}

/// Whether a file has `link::elf` in a path, in a group or not, or all that `link` has.
fn names_the_elf_writer(text: &str) -> bool {
    after(text, "link").iter().any(|path| matches!(path[0].as_str(), "elf" | "*"))
}

/// What follows each `name::`, as `uses` has it for `crate`.
fn after(text: &str, name: &str) -> Vec<Vec<String>> {
    let code: String =
        text.lines().map(|line| line.split("//").next().unwrap_or_default()).fold(String::new(), |code, line| code + line + "\n");
    let words = words(&code);
    let mut found = Vec::new();
    for (at, pair) in words.windows(2).enumerate() {
        if pair == [name, "::"] {
            expand(&words, at + 2, &[], &mut found);
        }
    }
    found
}

/// Names, `::`, and any other character on its own.
fn words(code: &str) -> Vec<&str> {
    let mut words = Vec::new();
    let mut rest = code.trim_start();
    while let Some(first) = rest.chars().next() {
        let name = rest.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(rest.len());
        let length = if name > 0 {
            name
        } else if rest.starts_with("::") {
            2
        } else {
            first.len_utf8()
        };
        words.push(&rest[..length]);
        rest = rest[length..].trim_start();
    }
    words
}

/// Adds the paths that start at `at`, after `before`, and says where they end.
fn expand(words: &[&str], mut at: usize, before: &[String], found: &mut Vec<Vec<String>>) -> usize {
    let mut path = before.to_vec();
    loop {
        match words.get(at) {
            Some(&"{") => {
                at += 1;
                while words.get(at).is_some_and(|word| *word != "}") {
                    at = if words[at] == "," { at + 1 } else { expand(words, at, &path, found) };
                }
                return at + 1;
            }
            Some(word) => path.push((*word).to_owned()),
            None => return at,
        }
        at += 1;
        if words.get(at) != Some(&"::") {
            break;
        }
        at += 1;
    }
    found.push(path);
    if words.get(at) == Some(&"as") { at + 2 } else { at }
}

/// The files that define what `path` names, below the module whose files are at `module`: with its last
/// module's name and nothing after it, all of that module's.
fn defined_in(module: &Path, path: &[String]) -> Vec<PathBuf> {
    let inside = |name: &str| module.join(name);
    match path.first().map(String::as_str) {
        None | Some("self" | "*") => module_files(module),
        Some(name) if !module_files(&inside(name)).is_empty() => defined_in(&inside(name), &path[1..]),
        Some(name) => {
            let mut files = module_files(module);
            files.retain(|file| defines(&read(file), name));
            files
        }
    }
}

/// `module.rs` and all in `module/`.
fn module_files(module: &Path) -> Vec<PathBuf> {
    let mut found = files(module);
    found.extend(Some(module.with_extension("rs")).filter(|file| file.is_file()));
    found
}

fn defines(text: &str, name: &str) -> bool {
    let kinds = ["const", "enum", "fn", "static", "struct", "trait", "type"];
    let words = words(text);
    words.windows(2).any(|pair| kinds.contains(&pair[0]) && pair[1] == name)
        || words.windows(3).any(|three| three == ["macro_rules", "!", name])
}

/// `path` if it is a file, or the Rust files anywhere below it.
fn files(path: &Path) -> Vec<PathBuf> {
    if path.is_file() {
        return vec![path.to_owned()];
    }
    let entries = fs::read_dir(path).into_iter().flatten().map(|entry| entry.expect("a folder's entry").path());
    let below = entries.filter(|entry| entry.is_dir() || entry.extension().is_some_and(|end| end == "rs"));
    below.flat_map(|entry| files(&entry)).collect()
}

fn read(file: &Path) -> String {
    fs::read_to_string(file).unwrap_or_else(|e| panic!("{}: {e}", file.display()))
}
