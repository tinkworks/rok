//! A new Rust-like language and its compiler, built for compile and run speed: query-based and incremental, with its own back end and linker.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};
use rok::fmt;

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

fn fmt_files(args: &FmtArgs) -> u8 {
    let mut code = 0u8;
    let mut files = Vec::new();
    for path in &args.paths {
        if let Err(e) = find(path, true, &mut files) {
            eprintln!("rok fmt: {}: {e}", path.display());
            code = NO_INPUT;
        }
    }
    if files.is_empty() && code == 0 {
        eprintln!("rok fmt: no .rok file in {}", args.paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", "));
        return NO_INPUT;
    }
    for file in &files {
        code = code.max(fmt_file(file, args.check));
    }
    code
}

/// Adds `path` if it is a file, or the `.rok` files under it, in name order, if it is a directory.
/// Hidden directories are skipped; a named file is taken whatever its extension.
fn find(path: &Path, named: bool, out: &mut Vec<PathBuf>) -> io::Result<()> {
    let meta = if named { fs::metadata(path)? } else { fs::symlink_metadata(path)? };
    if meta.is_file() {
        if named || path.extension().is_some_and(|e| e == "rok") {
            out.push(path.to_path_buf());
        }
    } else if meta.is_dir() && (named || !path.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'))) {
        let mut entries = fs::read_dir(path)?.map(|e| e.map(|e| e.path())).collect::<io::Result<Vec<_>>>()?;
        entries.sort();
        for entry in entries {
            find(&entry, false, out)?;
        }
    }
    Ok(())
}

fn fmt_file(path: &Path, check: bool) -> u8 {
    let text = match fs::read(path).map(String::from_utf8) {
        Ok(Ok(text)) => text,
        Ok(Err(_)) => {
            eprintln!("rok fmt: {}: not UTF-8", path.display());
            return NO_INPUT;
        }
        Err(e) => {
            eprintln!("rok fmt: {}: {e}", path.display());
            return NO_INPUT;
        }
    };
    let formatted = match fmt::format(&text) {
        Ok(f) => f,
        Err(fmt::Error::Syntax(diagnostics)) => {
            for d in &diagnostics {
                let (line, col) = line_col(&text, d.span.start as usize);
                eprintln!("{}:{line}:{col}: {}", path.display(), d.message);
            }
            eprintln!("rok fmt: {}: not formatted: it has syntax errors", path.display());
            return SYNTAX;
        }
        Err(e @ fmt::Error::TooLarge) => {
            eprintln!("rok fmt: {}: {e}", path.display());
            return NO_INPUT;
        }
    };
    if formatted == text {
        return 0;
    }
    println!("{}", path.display());
    if check {
        return UNFORMATTED;
    }
    match replace(path, &formatted) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("rok fmt: {}: {e}", path.display());
            NO_INPUT
        }
    }
}

/// Writes beside the file and renames over it, so that a failed write leaves the file as it was.
fn replace(path: &Path, text: &str) -> io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".fmt-tmp");
    let tmp = PathBuf::from(tmp);
    fs::write(&tmp, text).and_then(|()| fs::rename(&tmp, path)).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

/// The 1-based line and column (in characters) of a byte offset.
fn line_col(text: &str, at: usize) -> (usize, usize) {
    let before = text.get(..at).unwrap_or(text);
    let line = before.matches('\n').count().saturating_add(1);
    let col = before.rsplit('\n').next().unwrap_or_default().chars().count().saturating_add(1);
    (line, col)
}
