//! A new Rust-like language and its compiler, built for compile and run speed: query-based and incremental, with its own back end and linker.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};
use rok::syntax::Diagnostic;
use rok::{files, fmt};

#[derive(Parser)]
#[command(name = "rok", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Formats rok files in the one layout of docs/fmt.md, in place, and lists the files it changed.
    ///
    /// Exits 0 when every file is formatted, 1 when `--check` found one that isn't, 3 when a file has
    /// syntax errors (it is left as it is) and 4 when there is no input or a file can't be read or
    /// written. With several, the highest.
    Fmt(FmtArgs),
}

#[derive(Args)]
struct FmtArgs {
    /// Change nothing: list the files that are not formatted.
    #[arg(long)]
    check: bool,
    /// Files, and directories to search for `.rok` files.
    #[arg(required = true)]
    paths: Vec<PathBuf>,
}

const UNFORMATTED: u8 = 1;
const SYNTAX: u8 = 3;
const NO_INPUT: u8 = 4;

fn main() -> ExitCode {
    match Cli::parse().command {
        Command::Fmt(args) => ExitCode::from(fmt_files(&args)),
    }
}

/// Prints to stderr. If that is closed there is nobody to tell; the exit code still says it.
fn complain(message: &str) {
    let _ = writeln!(io::stderr().lock(), "{message}");
}

/// Prints a changed file's name; false if stdout can't be written. A closed pipe, as after `| head -1`, is
/// not an error: whoever read it has enough, and the files are still formatted.
fn list(path: &Path) -> bool {
    match writeln!(io::stdout().lock(), "{}", path.display()) {
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => {
            complain(&format!("rok fmt: stdout: {e}"));
            false
        }
        _ => true,
    }
}

fn fmt_files(args: &FmtArgs) -> u8 {
    let mut code = 0u8;
    let mut files = Vec::new();
    for path in &args.paths {
        if !find(path, true, &mut files) {
            code = NO_INPUT;
        }
    }
    if files.is_empty() && code == 0 {
        complain(&format!(
            "rok fmt: no .rok file in {}",
            args.paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")
        ));
        return NO_INPUT;
    }
    // Where a file was written: only there is a directory read again, once.
    let mut written = BTreeSet::new();
    for file in &files {
        code = code.max(fmt_file(file, args.check, &mut written));
    }
    for dir in &written {
        files::remove_leftovers(dir);
    }
    code
}

/// Adds `path` if it is a file, or the `.rok` files under it, in name order, if it is a directory.
/// Hidden directories and symlinks are skipped; a named file is taken whatever its extension. False if
/// something couldn't be read: it is reported and the search goes on.
fn find(path: &Path, named: bool, out: &mut Vec<PathBuf>) -> bool {
    let failed = |e: io::Error| {
        complain(&format!("rok fmt: {}: {e}", path.display()));
        false
    };
    let meta = match if named { fs::metadata(path) } else { fs::symlink_metadata(path) } {
        Ok(meta) => meta,
        Err(e) => return failed(e),
    };
    let mut ok = true;
    if meta.is_file() {
        if named || path.extension().is_some_and(|e| e == "rok") {
            out.push(path.to_path_buf());
        }
    } else if meta.is_dir() && (named || !path.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'))) {
        let entries = match fs::read_dir(path) {
            Ok(entries) => entries,
            Err(e) => return failed(e),
        };
        let mut paths = Vec::new();
        for entry in entries {
            match entry {
                Ok(entry) => paths.push(entry.path()),
                Err(e) => ok = failed(e),
            }
        }
        paths.sort();
        for path in paths {
            ok &= find(&path, false, out);
        }
    }
    ok
}

/// Formats one file, and adds its directory to `written` if it was replaced.
fn fmt_file(path: &Path, check: bool, written: &mut BTreeSet<PathBuf>) -> u8 {
    let failed = |e: &dyn std::fmt::Display| {
        complain(&format!("rok fmt: {}: {e}", path.display()));
        NO_INPUT
    };
    let text = match fs::read(path).map(String::from_utf8) {
        Ok(Ok(text)) => text,
        Ok(Err(_)) => return failed(&"not UTF-8"),
        Err(e) => return failed(&e),
    };
    let formatted = match fmt::format(&text) {
        Ok(f) => f,
        Err(fmt::Error::Syntax(diagnostics)) => {
            complain(&format!("{}rok fmt: {}: not formatted: it has syntax errors", located(path, &text, &diagnostics), path.display()));
            return SYNTAX;
        }
        Err(e @ fmt::Error::TooLarge) => return failed(&e),
    };
    if formatted == text {
        return 0;
    }
    if !check {
        match files::replace(path, &text, &formatted) {
            Ok(dir) => _ = written.insert(dir),
            Err(e) => return failed(&e),
        }
    }
    match (list(path), check) {
        (false, _) => NO_INPUT,
        (true, true) => UNFORMATTED,
        (true, false) => 0,
    }
}

/// A line for each diagnostic, with its 1-based line and column, in characters. Each is counted from the
/// one before, which is before it in the text, so that many of them take one pass.
fn located(path: &Path, text: &str, diagnostics: &[Diagnostic]) -> String {
    let mut out = String::new();
    let (mut at, mut line, mut col) = (0usize, 1usize, 1usize);
    for d in diagnostics {
        let start = d.span.start as usize;
        for c in text.get(at..start).unwrap_or_default().chars() {
            (line, col) = if c == '\n' { (line.saturating_add(1), 1) } else { (line, col.saturating_add(1)) };
        }
        at = at.max(start);
        let _ = writeln!(out, "{}:{line}:{col}: {}", path.display(), d.message);
    }
    out
}
