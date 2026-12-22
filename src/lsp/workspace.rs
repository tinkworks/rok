//! The files of the workspace: those open in the editor as it has them, the others as they are on disk.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use super::buffer::{Buffer, Change};
use super::features::{self, Document, Failure, Feature, Problem};
use super::position::{Encoding, Lines, Locator};
use super::wire::Cancel;
use super::{uri, wire};
use crate::cli::json::Json;
use crate::query::Db;
use crate::syntax::{self, BYTE_ORDER_MARK, NotUtf8, Span};

/// What a program is made of. One folder's comes before that of a folder in it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Home {
    /// Every `.rok` file under it.
    Folder(PathBuf),
    /// One open document, by its URI, that belongs to no folder.
    Alone(String),
}

/// Files compiled together, and the database for them.
#[derive(Default)]
struct Program {
    db: Db,
    /// Folders still to be searched for files.
    unsearched: Vec<PathBuf>,
    /// The files found on disk that aren't open.
    on_disk: BTreeSet<String>,
    /// Those of them that can't be read as text.
    unreadable: BTreeMap<String, Unreadable>,
    /// The open documents' URIs, by the file's name here.
    open: BTreeMap<String, String>,
    /// Files whose diagnostics the client hasn't been told.
    changed: BTreeSet<String>,
}

/// Why a file has no text, and the text before the place where that is.
struct Unreadable {
    problem: Problem,
    before: String,
}

impl Unreadable {
    fn new(e: &dyn std::fmt::Display) -> Unreadable {
        Unreadable { problem: Problem::whole(e.to_string()), before: String::new() }
    }

    /// The range is empty: the bytes there are no character.
    fn not_utf8(e: NotUtf8) -> Unreadable {
        let before = without_mark(e.before);
        let at = u32::try_from(before.len()).unwrap_or(u32::MAX);
        Unreadable { problem: Problem { span: Span { start: at, end: at }, ..Problem::from(&e.diagnostic) }, before }
    }
}

/// The text of a file on disk as an editor has it once it is open there, so that places in it are right: a
/// byte-order mark is no part of it. In an open document they are counted as the client's text has it.
fn without_mark(mut text: String) -> String {
    if text.starts_with(BYTE_ORDER_MARK) {
        text.drain(..BYTE_ORDER_MARK.len());
    }
    text
}

struct Open {
    home: Home,
    /// The file's name in its program.
    name: String,
    /// As the client counts, or null.
    version: Json,
    buffer: Buffer,
    /// The text has edits that the database hasn't.
    ahead: bool,
}

pub(super) struct Workspace {
    encoding: Encoding,
    folders: Vec<PathBuf>,
    programs: BTreeMap<Home, Program>,
    documents: BTreeMap<String, Open>,
    /// The URIs of documents that the client was told have problems.
    published: BTreeSet<String>,
    /// Some of those may be in no program any more.
    review: bool,
}

/// The protocol's severity of an error. The compiler has no warnings yet.
const ERROR: usize = 1;

fn publish(uri: &str, version: Option<Json>, problems: &[Problem], mut places: Locator<'_>) -> Json {
    let one = |p: &Problem| {
        let mut fields = vec![
            ("range", places.range(p.span.start as usize, p.span.end as usize)),
            ("severity", ERROR.into()),
            ("source", "rok".into()),
            ("message", (&*p.message).into()),
        ];
        fields.extend(p.code.map(|code| ("code", code.into())));
        Json::object(fields)
    };
    let mut fields = vec![("uri", uri.into()), ("diagnostics", Json::Array(problems.iter().map(one).collect()))];
    fields.extend(version.map(|v| ("version", v)));
    wire::notification("textDocument/publishDiagnostics", Json::object(fields))
}

/// Whether the compiler takes the file at `name` for one of the folder's, as `rok fmt` and `rok check` search
/// it: a `.rok` file, with nothing hidden and no symlink on the way.
fn belongs(folder: &Path, name: &str) -> bool {
    let mut path = folder.to_path_buf();
    let mut parts = name.split('/').peekable();
    let mut visible = is_rok(Path::new(name));
    while let Some(part) = parts.next() {
        path.push(part);
        // A hidden file counts. What isn't on disk yet is no symlink.
        visible &= !(part.starts_with('.') && parts.peek().is_some());
        visible = visible && !fs::symlink_metadata(&path).is_ok_and(|m| m.is_symlink());
    }
    visible
}

fn is_rok(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "rok")
}

impl Program {
    /// Reads the file `name` again, unless the client has it open.
    fn load(&mut self, folder: &Path, name: String) {
        if self.open.contains_key(&name) {
            return;
        }
        let path = folder.join(&name);
        self.unreadable.remove(&name);
        let is_there = belongs(folder, &name) && fs::symlink_metadata(&path).is_ok_and(|m| m.is_file());
        let read = is_there.then(|| fs::read(&path));
        let problem = match read.map(|r| r.map(syntax::decode)) {
            Some(Ok(Ok(text))) => self.db.set_source(&name, without_mark(text)).err().map(|e| Unreadable::new(&e)),
            Some(Ok(Err(e))) => Some(Unreadable::not_utf8(e)),
            Some(Err(e)) => Some(Unreadable::new(&e)),
            None => {
                self.on_disk.remove(&name);
                // Not a name the database knows, or gone.
                let _ = self.db.remove_source(&name);
                self.changed.insert(name);
                return;
            }
        };
        if let Some(problem) = problem {
            let _ = self.db.remove_source(&name);
            self.unreadable.insert(name.clone(), problem);
        }
        self.on_disk.insert(name.clone());
        self.changed.insert(name);
    }

    /// Reads the `.rok` files of one folder and leaves the folders in it for later. Returns what went wrong.
    fn search(&mut self, folder: &Path, dir: &Path) -> Vec<String> {
        let mut failed = Vec::new();
        let mut entries = match fs::read_dir(dir) {
            Ok(entries) => entries.filter_map(|e| e.map_err(|e| failed.push(format!("{}: {e}", dir.display()))).ok()).collect(),
            Err(e) => return vec![format!("{}: {e}", dir.display())],
        };
        let by_name: &mut Vec<fs::DirEntry> = &mut entries;
        by_name.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            let (path, hidden) = (entry.path(), entry.file_name().to_string_lossy().starts_with('.'));
            // Not through a symlink: this is about the entry itself.
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() && !hidden {
                self.unsearched.push(path);
            } else if kind.is_file() && is_rok(&path) {
                match uri::below(folder, &path) {
                    Some(name) => self.load(folder, name),
                    None => failed.push(format!("{}: a name that is not UTF-8", path.display())),
                }
            }
        }
        failed
    }
}

impl Workspace {
    pub(super) fn new(encoding: Encoding) -> Workspace {
        Workspace {
            encoding,
            folders: Vec::new(),
            programs: BTreeMap::new(),
            documents: BTreeMap::new(),
            published: BTreeSet::new(),
            review: false,
        }
    }

    /// Adds and removes folders, by URI, and starts over with the files on disk.
    pub(super) fn set_folders(&mut self, added: &[&str], removed: &[&str]) {
        let paths = |uris: &[&str]| uris.iter().filter_map(|u| uri::to_path(u)).collect::<Vec<_>>();
        let gone = paths(removed);
        self.folders.retain(|f| !gone.contains(f));
        self.folders.extend(paths(added));
        self.folders.sort();
        self.folders.dedup();
        self.programs.clear();
        self.review = true;
        let mut last: Option<&PathBuf> = None;
        for folder in &self.folders {
            // A folder inside another is part of it.
            if last.is_some_and(|l| folder.starts_with(l)) {
                continue;
            }
            last = Some(folder);
            self.programs.insert(Home::Folder(folder.clone()), Program { unsearched: vec![folder.clone()], ..Program::default() });
        }
        for (uri, open) in std::mem::take(&mut self.documents) {
            self.open(uri, open.version, open.buffer.text);
        }
    }

    /// The program a document belongs to, and its name there.
    fn place(&self, uri: &str) -> (Home, String) {
        let path = uri::to_path(uri);
        let in_folder = path.as_ref().and_then(|path| {
            self.programs.iter().find_map(|(home, program)| {
                let Home::Folder(folder) = home else { return None };
                let name = uri::below(folder, path)?;
                // The same file under two URIs: the second is on its own.
                let other = program.open.get(&name).is_some_and(|open| open != uri);
                (belongs(folder, &name) && !other).then(|| (home.clone(), name))
            })
        });
        in_folder.unwrap_or_else(|| {
            let name = path.as_ref().and_then(|p| p.file_name()).and_then(|n| n.to_str()).unwrap_or("untitled.rok");
            (Home::Alone(uri.into()), name.into())
        })
    }

    #[cfg(test)]
    pub(super) fn text(&self, uri: &str) -> Option<&str> {
        self.documents.get(uri).map(|open| open.buffer.text.as_str())
    }

    pub(super) fn is_open(&self, uri: &str) -> bool {
        self.documents.contains_key(uri)
    }

    pub(super) fn open(&mut self, uri: String, version: Json, text: String) {
        let (mut home, mut name) = self.place(&uri);
        // A name the database refuses, such as one with a `\`, is no file of a program.
        if self.programs.entry(home.clone()).or_default().db.set_source(&name, String::new()).is_err() {
            (home, name) = (Home::Alone(uri.clone()), "untitled.rok".into());
        }
        let program = self.programs.entry(home.clone()).or_default();
        program.open.insert(name.clone(), uri.clone());
        program.unreadable.remove(&name);
        program.on_disk.remove(&name);
        program.changed.insert(name.clone());
        self.review = true;
        self.documents.insert(uri, Open { home, name, version, buffer: Buffer::new(text), ahead: true });
    }

    /// Makes the changes in order. False if the document isn't open.
    pub(super) fn change(&mut self, uri: &str, version: Json, changes: Vec<Change>) -> bool {
        let Some(open) = self.documents.get_mut(uri) else { return false };
        for change in changes {
            open.buffer.apply(change, self.encoding);
        }
        open.version = version;
        open.ahead = true;
        if let Some(program) = self.programs.get_mut(&open.home) {
            program.changed.insert(open.name.clone());
        }
        true
    }

    /// The file is as on disk again, unless it is open under another URI. False if the document isn't open.
    pub(super) fn close(&mut self, uri: &str) -> bool {
        let Some(open) = self.documents.remove(uri) else { return false };
        self.review = true;
        match &open.home {
            Home::Alone(_) => _ = self.programs.remove(&open.home),
            Home::Folder(folder) => {
                let Some(program) = self.programs.get_mut(&open.home) else { return true };
                program.open.remove(&open.name);
                let path = uri::to_path(uri);
                // Open under another spelling of its URI too: that one is the file now.
                let other = self.documents.keys().find(|other| uri::to_path(other) == path).cloned();
                if let Some((other, open)) = other.and_then(|uri| self.documents.remove_entry(&uri)) {
                    self.programs.remove(&open.home);
                    self.open(other, open.version, open.buffer.text);
                } else {
                    program.load(folder, open.name);
                }
            }
        }
        true
    }

    /// The client says that the file at `uri` was made, changed or deleted.
    pub(super) fn changed_on_disk(&mut self, uri: &str) {
        let Some(path) = uri::to_path(uri) else { return };
        for (home, program) in &mut self.programs {
            if let Home::Folder(folder) = home
                && let Some(name) = uri::below(folder, &path)
            {
                program.load(folder, name);
            }
        }
    }

    /// Whether there are folders still to search.
    pub(super) fn is_loading(&self) -> bool {
        self.programs.values().any(|p| !p.unsearched.is_empty())
    }

    pub(super) fn has_news(&self) -> bool {
        self.review || self.programs.values().any(|p| !p.changed.is_empty())
    }

    /// Reads the files of one more folder, so that messages can be handled between two. Returns what couldn't be
    /// read.
    pub(super) fn search_one(&mut self) -> Vec<String> {
        for (home, program) in &mut self.programs {
            if let Home::Folder(folder) = home
                && let Some(next) = program.unsearched.pop()
            {
                // What was there before the folders changed, and isn't now.
                self.review = true;
                return program.search(folder, &next);
            }
        }
        Vec::new()
    }

    /// Brings the document's program up to date and asks the feature.
    pub(super) fn ask(&mut self, feature: &Feature, uri: &str, params: &Json, cancel: &Cancel) -> Result<Json, Failure> {
        let not_open = || Failure::new(wire::INVALID_PARAMS, format!("{uri} is not open"));
        let home = self.documents.get(uri).ok_or_else(not_open)?.home.clone();
        self.update(&home);
        let open = self.documents.get(uri).ok_or_else(not_open)?;
        let view = self.programs.get_mut(&home).ok_or_else(not_open)?.db.sync();
        let file = view.file(&open.name).ok_or_else(not_open)?;
        let (text, lines) = (open.buffer.text.as_str(), &open.buffer.lines);
        (feature.run)(&Document { view, file, text, lines, encoding: self.encoding, cancel }, params)
    }

    /// Gives the database the open documents' texts. Edits since the last time are one.
    fn update(&mut self, home: &Home) {
        let Some(program) = self.programs.get_mut(home) else { return };
        for uri in program.open.values() {
            if let Some(open) = self.documents.get_mut(uri).filter(|o| o.ahead) {
                open.ahead = false;
                // `open` made sure that the name is one.
                let _ = program.db.set_source(&open.name, open.buffer.text.clone());
            }
        }
    }

    /// The `publishDiagnostics` for every file that changed: one for each open document, and for others when
    /// they have problems or no longer do. `versions`: whether the client wants the document's version.
    pub(super) fn news(&mut self, versions: bool) -> Vec<Json> {
        let homes: Vec<Home> = self.programs.iter().filter(|(_, p)| !p.changed.is_empty()).map(|(h, _)| h.clone()).collect();
        let mut out = Vec::new();
        for home in homes {
            self.update(&home);
            let Some(program) = self.programs.get_mut(&home) else { continue };
            let changed = std::mem::take(&mut program.changed);
            let view = program.db.sync();
            for name in changed {
                let open = program.open.get(&name).and_then(|uri| Some((uri, self.documents.get(uri)?)));
                let uri = match (&home, open) {
                    (Home::Folder(folder), None) => uri::from_path(&folder.join(&name)),
                    (_, Some((uri, _))) | (Home::Alone(uri), None) => uri.clone(),
                };
                if open.is_none() && self.documents.contains_key(&uri) {
                    // Open, but in a program of its own: what is on disk says nothing about it.
                    continue;
                }
                let file = view.file(&name);
                let unreadable = program.unreadable.get(&name);
                let problems = match (file, unreadable) {
                    (_, Some(why)) => vec![why.problem.clone()],
                    (Some(file), None) => features::problems(view, file),
                    (None, None) => Vec::new(),
                };
                if !problems.is_empty() {
                    self.published.insert(uri.clone());
                } else if !self.published.remove(&uri) && open.is_none() {
                    continue;
                }
                let parsed = file.and_then(|f| view.parse_file(f)).map_or("", |p| &*p.text);
                let text = unreadable.map_or(parsed, |why| &why.before);
                let own;
                let lines = if let Some((_, open)) = open {
                    &open.buffer.lines
                } else {
                    own = Lines::new(if problems.is_empty() { "" } else { text });
                    &own
                };
                let version = open.map(|(_, o)| o.version.clone()).filter(|v| versions && *v != Json::Null);
                out.push(publish(&uri, version, &problems, Locator::new(text, lines, self.encoding)));
            }
        }
        if !std::mem::take(&mut self.review) {
            return out;
        }
        // Files that no program has any more, as after a document on its own is closed.
        let (kept, gone) = std::mem::take(&mut self.published).into_iter().partition(|uri| self.has(uri));
        self.published = kept;
        out.extend(gone.iter().map(|uri| publish(uri, None, &[], Locator::new("", &Lines::new(""), self.encoding))));
        out
    }

    /// Whether the diagnostics told for this URI are about a document that is open, or a file that a program has or
    /// may still find.
    fn has(&self, uri: &str) -> bool {
        let is_file = |home: &Home, program: &Program| {
            let Home::Folder(folder) = home else { return false };
            let Some(name) = uri::to_path(uri).and_then(|path| uri::below(folder, &path)) else { return false };
            // Not under another spelling of its URI, nor open under one: that one has the diagnostics.
            uri::from_path(&folder.join(&name)) == uri
                && !program.open.contains_key(&name)
                && (!program.unsearched.is_empty() || program.on_disk.contains(&name))
        };
        self.documents.contains_key(uri) || self.programs.iter().any(|(home, program)| is_file(home, program))
    }
}
