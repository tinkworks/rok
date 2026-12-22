//! Type checks and borrow checks the small programs in tests/check/: those in `ok` have no error, and each in `err` says in
//! comments what is wrong with it.
//!
//! ```text
//!     let x: i64 = true;
//! //         --- expected because of this type
//! //               ^^^^ R0201 expected `i64`, found `bool`
//! ```
//!
//! `^` is under an error's place, up to the end of its line, and `-` under a second place, which belongs to
//! that error. `+` is under each part that its fix would replace, with the new text, if any; one that
//! only puts text in is marked at the character after it. They are compared as sets: the order
//! says nothing.
//! There is no room under a line's first two columns: a place there is marked under the third.
//! `//# b.rok` starts another file of the same program.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use rok::check::Code;
use rok::query::{Db, FileId, Note, View};

/// The programs in a directory, by name.
fn programs(dir: &str) -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(dir);
    let mut files: Vec<_> =
        std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "rok")).collect();
    files.sort();
    assert!(!files.is_empty(), "no program in {}", dir.display());
    files
}

/// A program's files, by name.
fn split(text: &str) -> Vec<(String, String)> {
    let mut files = vec![("a.rok".to_string(), String::new())];
    for line in text.split_inclusive('\n') {
        if let Some(name) = line.strip_prefix("//# ") {
            files.push((name.trim().to_string(), String::new()));
        }
        files.last_mut().unwrap().1.push_str(line);
    }
    files
}

/// Where and what, as the comments write it: the file, the line, the columns, and the words.
type Said = (String, usize, (usize, usize), String);

fn expected(files: &[(String, String)]) -> BTreeSet<Said> {
    let mut out = BTreeSet::new();
    for (name, text) in files {
        let mut code = 0;
        for (n, line) in text.lines().enumerate() {
            let marks = line.trim_start().strip_prefix("//").map(str::trim_start).filter(|m| m.starts_with(['^', '-', '+']));
            let Some(marks) = marks else {
                code = n;
                continue;
            };
            let start = line.len() - marks.len();
            let mark = &marks[..1];
            let words = marks.trim_start_matches(mark);
            out.insert((name.clone(), code + 1, (start, line.len() - words.len()), format!("{mark}{words}").trim_end().to_string()));
        }
    }
    out
}

fn found(view: View<'_>) -> BTreeSet<Said> {
    let said = |note: &Note, mark: &str| {
        let text = &view.parse_file(note.file).unwrap().text;
        let (start, end) = (note.span.start as usize, note.span.end as usize);
        let line_start = text[..start].rfind('\n').map_or(0, |i| i + 1);
        let end = text[start..end].find('\n').map_or(end, |i| start + i).max(start + 1);
        let line = text[..start].matches('\n').count() + 1;
        let columns = ((start - line_start).max(2), (end - line_start).max(3));
        (view.path(note.file).to_string(), line, columns, format!("{mark} {}", note.message).trim_end().to_string())
    };
    let mut out = BTreeSet::new();
    for &def in view.files().iter().flat_map(|&f| view.items(f).defs.iter()) {
        let (checked, borrows) = (view.type_check(def).unwrap(), view.borrow_check(def).unwrap());
        assert!(borrows.broken || checked.diagnostics.is_empty() && borrows.diagnostics.is_empty());
        for d in checked.diagnostics.iter().chain(&borrows.diagnostics) {
            let shown = view.show(def, d).unwrap();
            assert_eq!(shown.related.len(), d.related.len());
            out.insert(said(&shown.main, &format!("^ {}", shown.code.as_str())));
            out.extend(shown.related.iter().map(|r| said(r, "-")));
            let fix = shown.fix.iter().inspect(|f| assert!(!f.message.is_empty() && !f.edits.is_empty()));
            out.extend(fix.flat_map(|f| &f.edits).map(|e| said(e, "+")));
        }
    }
    out
}

fn db(files: &[(String, String)]) -> Db {
    let mut db = Db::new();
    for (path, text) in files {
        db.set_source(path, text.clone()).unwrap();
    }
    db
}

fn syntax_errors(view: View<'_>) -> usize {
    let errors = |&f: &FileId| view.parse_file(f).unwrap().tree.as_ref().unwrap().diagnostics().len();
    view.files().iter().map(errors).sum()
}

#[test]
fn right_programs_have_no_error() {
    // The fixtures are formatted and later stages compile them.
    for path in programs("tests/check/ok").into_iter().chain(programs("tests/fixtures")) {
        let files = split(&std::fs::read_to_string(&path).unwrap());
        let mut db = db(&files);
        let view = db.sync();
        assert_eq!(syntax_errors(view), 0, "{}", path.display());
        assert_eq!(found(view), BTreeSet::new(), "{}", path.display());
        for &def in view.files().iter().flat_map(|&f| view.items(f).defs.iter()) {
            let checked = view.type_check(def).unwrap();
            assert!(!checked.broken && !view.borrow_check(def).unwrap().broken);
            assert_eq!(checked.body().is_some(), view.def_syntax(def).unwrap().0.as_ref().unwrap().text.starts_with("fn"));
        }
    }
}

#[test]
fn wrong_programs_say_what_is_wrong_and_where() {
    let mut codes = BTreeSet::new();
    let mut wrong = Vec::new();
    for path in programs("tests/check/err") {
        let files = split(&std::fs::read_to_string(&path).unwrap());
        let (want, mut db) = (expected(&files), db(&files));
        let view = db.sync();
        let name = path.file_stem().unwrap().to_str().unwrap().to_string();
        assert_eq!(syntax_errors(view) > 0, name.starts_with("syntax_"), "{name}: only a program named so has syntax errors");
        assert!(!want.is_empty(), "{name} expects nothing");
        let found = found(view);
        if found != want {
            let only =
                |a: &BTreeSet<Said>, b: &BTreeSet<Said>| a.difference(b).map(|s| format!("    {s:?}\n")).collect::<Vec<_>>().concat();
            wrong.push(format!("{name}\n  found, not expected:\n{}  expected, not found:\n{}", only(&found, &want), only(&want, &found)));
        }
        codes.extend(found.iter().filter_map(|s| s.3.strip_prefix("^ ")).map(|s| s[..5].to_string()));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    // It takes a program too large for a file here: src/borrow/tests.rs has it.
    codes.insert(Code::TooManyBorrows.as_str().to_string());
    // No program should have a mistake of the compiler.
    let untested: Vec<_> = Code::ALL.iter().filter(|c| **c != Code::Internal && !codes.contains(c.as_str())).collect();
    assert!(untested.is_empty(), "no program for {untested:?}");
}
