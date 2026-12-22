//! Finding and reading the rok files a command is given.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use super::args::{Arg, Kind};
use super::schema::{Field, Shape};
use super::{Context, Diagnostic, Exit};
use crate::syntax::decode;

pub(super) const PATHS: Arg = Arg { name: "paths", help: "Files, and directories to search for `.rok` files", kind: Kind::Paths };

pub(super) const ALL: Arg = Arg {
    name: "all-errors",
    help: "Report every error that is kept, 10,000 syntax errors a file, not only the first 100 of a file and 1,000 in all",
    kind: Kind::Flag,
};

pub(super) const FILE_COUNT: Field =
    Field::new("file_count", Shape::Integer, "How many files it read, each counted once however often it is named.");

/// The files that `paths` name or hold, each once. What can't be read is reported and the search goes on; the exit code
/// says so, or that there was nothing.
pub(super) fn find(paths: &[PathBuf], context: &mut Context) -> (Vec<PathBuf>, Exit) {
    let mut exit = Exit::Done;
    let mut files = Vec::new();
    // One path never finds a file twice: symlinks in a directory are skipped.
    let several = paths.len() > 1;
    let mut seen = HashSet::new();
    for path in paths {
        if several && path.canonicalize().is_ok_and(|path| !seen.insert(path)) {
            continue;
        }
        let mut found = Vec::new();
        if !search(path, true, &mut found, context) {
            exit = Exit::Input;
        }
        if several {
            // `path` itself, if it is a file, was looked for above.
            found.retain(|file| file == path || file.canonicalize().map_or(true, |file| seen.insert(file)));
        }
        files.append(&mut found);
    }
    if files.is_empty() && exit == Exit::Done {
        let paths = paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ");
        exit = context.failed_at_all(format!("no .rok file in {paths}"), Exit::Input);
    }
    (files, exit)
}

/// Adds `path` if it is a file, or the `.rok` files under it, in name order, if it is a directory.
/// Hidden directories and symlinks are skipped; a named file is taken whatever its extension. False if
/// something couldn't be read.
fn search(path: &Path, named: bool, out: &mut Vec<PathBuf>, context: &mut Context) -> bool {
    let meta = match if named { fs::metadata(path) } else { fs::symlink_metadata(path) } {
        Ok(meta) => meta,
        Err(e) => {
            context.failed(path, &e);
            return false;
        }
    };
    let mut ok = true;
    if meta.is_file() {
        if named || path.extension().is_some_and(|e| e == "rok") {
            out.push(path.to_path_buf());
        }
    } else if meta.is_dir() && (named || !path.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'))) {
        let entries = match fs::read_dir(path) {
            Ok(entries) => entries,
            Err(e) => {
                context.failed(path, &e);
                return false;
            }
        };
        let mut paths = Vec::new();
        for entry in entries {
            match entry {
                Ok(entry) => paths.push(entry.path()),
                Err(e) => {
                    context.failed(path, &e);
                    ok = false;
                }
            }
        }
        paths.sort();
        for path in paths {
            ok &= search(&path, false, out, context);
        }
    }
    ok
}

/// A file's text, or `None` after reporting why there is none.
pub(super) fn read(path: &Path, context: &mut Context) -> Option<String> {
    match fs::read(path).map(decode) {
        Ok(Ok(text)) => {
            context.read += 1;
            return Some(text);
        }
        Ok(Err(e)) => {
            let diagnostic = Diagnostic::not_utf8(path, &e);
            context.complain(&diagnostic.to_string());
            context.diagnostics.push(diagnostic);
        }
        Err(e) => _ = context.failed(path, &e),
    }
    None
}
