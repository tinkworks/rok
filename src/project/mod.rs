//! A project (docs/modules.md): the folder with a `rok.toml`, what that file says, and which files belong to it.
//!
//! [`find`] goes up from a path to the project's folder, [`Project::open`] reads its `rok.toml` ([`settings`]), and
//! [`Project::files`] lists its folders and programs ([`files`]). The last two don't stop at the first mistake: they give what
//! they could make out, and the [`Problem`]s.

#![deny(clippy::arithmetic_side_effects)]

mod code;
mod disk;
mod files;
mod settings;
#[cfg(test)]
mod tests;

use std::borrow::Cow;
use std::io;
use std::path::{Path, PathBuf};

pub use code::Code;
pub use files::{Files, Module, Program, Separate, Why};
pub use settings::{Settings, Text, word};

use crate::fixes::Fix;
use crate::syntax::{Kind, Span, decode, lex};
use disk::{Disk, Real};

/// The file that makes a folder a project.
pub const PROJECT_FILE: &str = "rok.toml";

/// The largest `rok.toml` that is read, in bytes. Whatever is larger was put there by mistake.
pub const LARGEST: u64 = 64 << 10;

/// Something wrong with a project. All of them are errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    /// `None` if something can't be read: then nobody knows whether the project is right.
    pub code: Option<&'static str>,
    pub at: Place,
    pub message: String,
    /// Other places that explain it.
    pub related: Vec<(Place, String)>,
    /// A change to the project's `rok.toml`.
    pub fix: Option<Box<Fix>>,
}

/// A file or a folder, or a part of `rok.toml`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub path: PathBuf,
    /// In [`Project::text`].
    pub span: Option<Span>,
}

impl Problem {
    fn new(code: Code, path: impl Into<PathBuf>, message: impl Into<String>) -> Problem {
        Problem { code: Some(code.as_str()), ..Problem::unread(path, message) }
    }

    fn unread(path: impl Into<PathBuf>, message: impl Into<String>) -> Problem {
        Problem { code: None, at: Place { path: path.into(), span: None }, message: message.into(), related: Vec::new(), fix: None }
    }
}

/// A project's folder and what its `rok.toml` says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Project {
    /// Without symlinks, and from the root of the file system.
    pub folder: PathBuf,
    /// Of `rok.toml`: all of it, or what is before the first bytes that aren't UTF-8. Empty if it can't be read.
    pub text: String,
    /// Without the values that are wrong.
    pub settings: Settings,
    /// What is wrong with `rok.toml`.
    pub problems: Vec<Problem>,
}

/// The folder of the project that a file or a folder belongs to: the first one with a `rok.toml`, going up from where the path
/// really is, but not past one with `.git`. `None` if there is none.
///
/// Whatever is called `rok.toml` counts, a folder or a symlink too: [`Project::open`] says what is wrong with it. What can't be
/// looked at is an error, since the project could be there.
pub fn find(from: &Path) -> Result<Option<PathBuf>, Problem> {
    let failed = |e: io::Error| Problem::unread(from, e.to_string());
    let real = from.canonicalize().map_err(failed)?;
    let folder = if real.metadata().map_err(failed)?.is_dir() { Some(real.as_path()) } else { real.parent() };
    folder.map_or(Ok(None), |folder| find_on(&Real, folder))
}

fn find_on(disk: &impl Disk, from: &Path) -> Result<Option<PathBuf>, Problem> {
    let has = |path: PathBuf| match disk.kind(&path) {
        Ok(kind) => Ok(kind.is_some()),
        Err(e) => Err(Problem::unread(path, e.to_string())),
    };
    for folder in from.ancestors() {
        if has(folder.join(PROJECT_FILE))? {
            return Ok(Some(folder.to_path_buf()));
        }
        if has(folder.join(".git"))? {
            break;
        }
    }
    Ok(None)
}

impl Project {
    /// Reads the `rok.toml` of a folder that [`find`] gave.
    pub fn open(folder: &Path) -> Project {
        Project::open_on(&Real, folder)
    }

    fn open_on(disk: &impl Disk, folder: &Path) -> Project {
        let path = folder.join(PROJECT_FILE);
        let mut project =
            Project { folder: folder.to_path_buf(), text: String::new(), settings: Settings::default(), problems: Vec::new() };
        match disk::whole_file(disk, &path, LARGEST) {
            Ok(bytes) => match decode(bytes) {
                Ok(text) => {
                    (project.settings, project.problems) = settings::read(&text, &path);
                    project.text = text;
                }
                Err(e) => {
                    let mut problem = Problem::unread(path, e.to_string());
                    problem.code = Some(e.diagnostic.code.as_str());
                    problem.at.span = Some(e.diagnostic.span);
                    project.problems.push(problem);
                    project.text = e.before;
                }
            },
            Err(problem) => project.problems.push(problem),
        }
        project
    }

    /// What the project's program is called, with every `-`: its `name`, or its folder's, which differs between worktrees. `None` without either:
    /// the folder is the root of the file system, or its name isn't UTF-8.
    pub fn name(&self) -> Option<&str> {
        self.settings.name.as_ref().map(|name| name.text.as_str()).or_else(|| self.folder.file_name()?.to_str())
    }

    /// Lists the project's files, in an order that depends on their names alone.
    pub fn files(&self) -> Files {
        files::list(&Real, self)
    }
}

/// Whether rok reads this as a name, so that a `use` can write it. `_` is none.
fn is_name(text: &str) -> bool {
    let whole = |s: Span| s.start == 0 && usize::try_from(s.end) == Ok(text.len());
    text != "_" && lex(text).is_ok_and(|t| t.len() == 2 && t.kind(0) == Kind::Ident && whole(t.span(0)))
}

/// Whether this has the characters of a name. If it is none, the language has it as a word.
fn is_word(text: &str) -> bool {
    text.bytes().next().is_some_and(|b| b.is_ascii_alphabetic()) && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Why this can't be the name of a folder with code.
fn not_a_name(text: &str) -> Cow<'static, str> {
    if is_word(text) { "it is a word of the language".into() } else { "a name has letters, digits and `_`, and no digit first".into() }
}
