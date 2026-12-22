//! The files of the workspace: those open in the editor as it has them, the others as they are on disk.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::buffer::{Buffer, Change};
use super::features::{Client, Document, Failure, Feature};
use super::position::{Encoding, Locator};
use super::wire::Cancel;
use super::{uri, wire};
use crate::cli::json::Json;
use crate::cli::program::{Fault, Near, built, faults_while};
use crate::query::{ContentHash, Db, FileId, View, hash_str};
use crate::syntax::{self, BYTE_ORDER_MARK, NotUtf8, Span, TooLarge};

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
    /// A folder or a name in it can't be read, so files may be missing.
    unlisted: bool,
    /// Something changed since `faults` were found.
    changed: bool,
    /// What is wrong, by file and then by place, and the names that it took a search to find.
    faults: Vec<Fault>,
    near: Near,
    /// Files whose diagnostics may be others than the client was told. The last one that was looked at.
    queue: VecDeque<String>,
    last: String,
    /// Why only the syntax was checked, if that is so. The client's log is told when it begins.
    partly: Option<&'static str>,
    /// How many rows the database had once all was checked in it for the first time.
    rows: Option<usize>,
}

/// Something about a whole file that isn't what the compiler finds in its code.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Problem {
    /// As `rok check` prints it.
    code: Option<&'static str>,
    span: Span,
    message: String,
}

/// Why a file has no text, and the text before the place where that is.
struct Unreadable {
    problem: Problem,
    before: String,
}

impl Unreadable {
    fn new(e: &dyn std::fmt::Display) -> Unreadable {
        Unreadable { problem: Problem { code: None, span: Span::default(), message: e.to_string() }, before: String::new() }
    }

    /// The range is empty: the bytes there are no character.
    fn not_utf8(e: NotUtf8) -> Unreadable {
        let before = without_mark(e.before);
        let at = u32::try_from(before.len()).unwrap_or(u32::MAX);
        let (code, message) = (Some(e.diagnostic.code.as_str()), e.diagnostic.message.into());
        Unreadable { problem: Problem { code, span: Span { start: at, end: at }, message }, before }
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
    /// The client hasn't heard what is wrong with this text.
    untold: bool,
}

pub(super) struct Workspace {
    encoding: Encoding,
    client: Client,
    folders: Vec<PathBuf>,
    programs: BTreeMap<Home, Program>,
    documents: BTreeMap<String, Open>,
    /// The files that the client was told have problems, by URI, and the hash of those.
    told: BTreeMap<String, ContentHash>,
    /// Some of those may be in no program any more.
    review: bool,
    /// Files changed on disk, so an open document may belong to another program than it did.
    moved: bool,
    /// How many rows for names that are gone a database may keep ([`Program::renew`]).
    pub(super) spare_rows: usize,
}

/// The most problems sent for one file. The next is how many more there are. VS Code shows no more either.
const MOST: usize = 1000;

/// How many files are looked at before messages are again.
const AT_ONCE: usize = 8;

/// The protocol's severity of an error. The compiler has no warnings yet.
const ERROR: usize = 1;

fn publish(uri: &str, version: Option<Json>, diagnostics: Json) -> Json {
    let mut fields = vec![("uri", uri.into()), ("diagnostics", diagnostics)];
    fields.extend(version.map(|v| ("version", v)));
    wire::notification("textDocument/publishDiagnostics", Json::object(fields))
}

/// As the protocol's `Diagnostic`.
fn diagnostic(range: Json, code: Option<&'static str>, message: &str) -> Vec<(&'static str, Json)> {
    let mut fields = vec![("range", range), ("severity", ERROR.into()), ("source", "rok".into()), ("message", message.into())];
    fields.extend(code.map(|code| ("code", code.into())));
    fields
}

/// The files of one program, to put places in them in the client's terms.
struct Places<'a> {
    view: View<'a>,
    home: &'a Home,
    open: &'a BTreeMap<String, String>,
    documents: &'a BTreeMap<String, Open>,
    encoding: Encoding,
    /// Those looked at so far.
    found: HashMap<FileId, Locator<'a>>,
}

impl Places<'_> {
    fn range(&mut self, file: FileId, span: Span) -> Json {
        let places = self.found.entry(file).or_insert_with(|| {
            let text = self.view.parse_file(file).map_or("", |p| &*p.text);
            match self.open.get(self.view.path(file)).and_then(|uri| self.documents.get(uri)) {
                // The database has its text of now: that is what was checked.
                Some(open) => Locator::new(text, &open.buffer.lines, self.encoding),
                None => Locator::of(text, self.encoding),
            }
        });
        places.range(span.start as usize, span.end as usize)
    }

    fn uri(&self, name: &str) -> String {
        match (self.open.get(name), self.home) {
            (Some(uri), _) | (None, Home::Alone(uri)) => uri.clone(),
            (None, Home::Folder(folder)) => uri::from_path(&folder.join(name)),
        }
    }

    /// What is wrong with a file, as the protocol's `Diagnostic[]`.
    fn diagnostics(&mut self, file: FileId, faults: &[Fault], near: &mut Near, client: Client) -> Json {
        let of = faults.partition_point(|f| f.file < file)..faults.partition_point(|f| f.file <= file);
        let faults = faults.get(of).unwrap_or_default();
        let mut out = Vec::new();
        for fault in faults.iter().take(MOST) {
            let words = fault.words(self.view, near);
            let mut message = words.main.message;
            let mut related = Vec::new();
            for note in &words.related {
                let (range, name) = (self.range(note.file, note.span), self.view.path(note.file));
                if client.related {
                    let place = Json::object([("uri", self.uri(name).into()), ("range", range)]);
                    related.push(Json::object([("location", place), ("message", note.message.as_str().into())]));
                } else {
                    // As `rok check` prints it, but for the column.
                    let line = range.get("start").and_then(|s| s.get("line")?.to_string().parse::<usize>().ok()).unwrap_or(0);
                    message.push_str(&format!("\n{name}:{}: note: {}", line.saturating_add(1), note.message));
                }
            }
            let mut fields = diagnostic(self.range(words.main.file, words.main.span), words.code, &message);
            if !related.is_empty() {
                fields.push(("relatedInformation", Json::Array(related)));
            }
            out.push(Json::object(fields));
        }
        let tree = self.view.parse_file(file).map(|p| p.tree.as_ref());
        if let Some(None) = tree {
            out.push(Json::object(diagnostic(self.range(file, Span::default()), None, &TooLarge.to_string())));
        }
        // Of too many syntax errors, the tree itself only counts the last.
        let more = faults.len().saturating_sub(MOST).saturating_add(tree.flatten().map_or(0, |t| t.omitted()));
        if more > 0 {
            let last = faults.iter().take(MOST).next_back().map_or(Span::default(), |f| f.span);
            out.push(Json::object(diagnostic(self.range(file, last), None, &format!("{more} more not shown"))));
        }
        Json::Array(out)
    }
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

fn is_gone<T>(read: &io::Result<T>) -> bool {
    read.as_ref().is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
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
        // One that goes away between the two is gone, as the client will say.
        let read = is_there.then(|| fs::read(&path)).filter(|r| !is_gone(r));
        let problem = match read.map(|r| r.map(syntax::decode)) {
            Some(Ok(Ok(text))) => self.db.set_source(&name, without_mark(text)).err().map(|e| Unreadable::new(&e)),
            Some(Ok(Err(e))) => Some(Unreadable::not_utf8(e)),
            Some(Err(e)) => Some(Unreadable::new(&e)),
            None => {
                self.on_disk.remove(&name);
                // Not a name the database knows, or gone.
                let _ = self.db.remove_source(&name);
                self.changed = true;
                return;
            }
        };
        if let Some(problem) = problem {
            let _ = self.db.remove_source(&name);
            self.unreadable.insert(name.clone(), problem);
        }
        self.on_disk.insert(name);
        self.changed = true;
    }

    /// Reads the `.rok` files of one folder and leaves the folders in it for later. Returns what went wrong.
    fn search(&mut self, folder: &Path, dir: &Path) -> Vec<String> {
        // Also without a file here: after the last folder all names can be checked.
        self.changed = true;
        let mut failed = Vec::new();
        let mut entries = match fs::read_dir(dir) {
            Ok(entries) => entries.filter_map(|e| e.map_err(|e| failed.push(format!("{}: {e}", dir.display()))).ok()).collect(),
            Err(_) if !dir.exists() => return failed,
            Err(e) => {
                self.unlisted = true;
                return vec![format!("{}: {e}", dir.display())];
            }
        };
        let by_name: &mut Vec<fs::DirEntry> = &mut entries;
        by_name.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            let (path, hidden) = (entry.path(), entry.file_name().to_string_lossy().starts_with('.'));
            // Not through a symlink: this is about the entry itself.
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(e) => {
                    failed.push(format!("{}: {e}", path.display()));
                    continue;
                }
            };
            if kind.is_dir() && !hidden {
                self.unsearched.push(path);
            } else if kind.is_file() && is_rok(&path) {
                match uri::below(folder, &path) {
                    Some(name) => self.load(folder, name),
                    None => failed.push(format!("{}: a name that is not UTF-8", path.display())),
                }
            }
        }
        self.unlisted |= !failed.is_empty();
        failed
    }

    /// Whether every file is there, so that a name that nobody defines is an error. `rok check` has the same rule.
    fn is_whole(&self) -> bool {
        self.unsearched.is_empty() && !self.unlisted && self.unreadable.is_empty()
    }

    /// Whether the database keeps more rows for what is gone than for what is there, and more than `spare`.
    fn is_worn(&self, spare: usize) -> bool {
        self.rows.is_some_and(|rows| self.db.rows() > rows.saturating_add(rows.max(spare)))
    }

    /// Starts a new database, since one never gives back the rows of names that are gone. All is checked again in it.
    fn renew(&mut self) {
        let mut db = Db::new();
        let view = self.db.sync();
        for &file in view.files() {
            if let Some(parsed) = view.parse_file(file) {
                // The name was one before.
                let _ = db.set_source(view.path(file), parsed.text.to_string());
            }
        }
        // They point into the old one.
        self.faults.clear();
        (self.db, self.rows, self.changed) = (db, None, true);
    }

    /// Finds everything that is wrong, as `rok check` does. False if it was stopped.
    fn check(&mut self, go_on: &(dyn Fn() -> bool + Sync)) -> bool {
        let (is_whole, is_loading) = (self.is_whole(), !self.unsearched.is_empty());
        let view = self.db.sync();
        let whole = is_whole && view.files().iter().all(|&f| view.parse_file(f).is_some_and(|p| p.tree.is_some()));
        let Some(faults) = faults_while(view, whole, go_on) else { return false };
        self.faults = faults;
        self.near = Near::default();
        self.changed = false;
        self.partly = match (whole, built(view)) {
            (false, _) if is_loading => None,
            (false, _) => Some("not every file of the program can be read"),
            (true, false) => Some("a part of the program isn't built yet"),
            (true, true) => None,
        };
        if whole && self.partly.is_none() && self.rows.is_none() {
            self.rows = Some(self.db.rows());
        }
        true
    }
}

impl Workspace {
    pub(super) fn new(encoding: Encoding, client: Client) -> Workspace {
        Workspace {
            encoding,
            client,
            folders: Vec::new(),
            programs: BTreeMap::new(),
            documents: BTreeMap::new(),
            told: BTreeMap::new(),
            review: false,
            moved: false,
            spare_rows: 10_000,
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
                // A name the database refuses, such as one with a `\`, is no file of a program.
                (Db::takes(&name) && belongs(folder, &name) && !other).then(|| (home.clone(), name))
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

    #[cfg(test)]
    pub(super) fn rows(&self) -> usize {
        self.programs.values().map(|p| p.db.rows()).max().unwrap_or(0)
    }

    pub(super) fn is_open(&self, uri: &str) -> bool {
        self.documents.contains_key(uri)
    }

    pub(super) fn open(&mut self, uri: String, version: Json, text: String) {
        let (mut home, mut name) = self.place(&uri);
        // Refused as a name on its own too.
        if self.programs.entry(home.clone()).or_default().db.set_source(&name, String::new()).is_err() {
            (home, name) = (Home::Alone(uri.clone()), "untitled.rok".into());
        }
        let program = self.programs.entry(home.clone()).or_default();
        program.open.insert(name.clone(), uri.clone());
        program.unreadable.remove(&name);
        program.on_disk.remove(&name);
        program.changed = true;
        self.review = true;
        self.documents.insert(uri, Open { home, name, version, buffer: Buffer::new(text), ahead: true, untold: true });
    }

    /// Makes the changes in order. False if the document isn't open.
    pub(super) fn change(&mut self, uri: &str, version: Json, changes: Vec<Change>) -> bool {
        let Some(open) = self.documents.get_mut(uri) else { return false };
        for change in changes {
            open.buffer.apply(change, self.encoding);
        }
        open.version = version;
        (open.ahead, open.untold) = (true, true);
        if let Some(program) = self.programs.get_mut(&open.home) {
            program.changed = true;
        }
        true
    }

    /// The file is as on disk again, unless it is open under another URI. False if the document isn't open.
    pub(super) fn close(&mut self, uri: &str) -> bool {
        let Some(open) = self.documents.remove(uri) else { return false };
        self.review = true;
        match &open.home {
            Home::Alone(_) => {
                self.programs.remove(&open.home);
                // A folder may have it by now, as when a file took a symlink's place. Nothing was told of it while this was open.
                self.changed_on_disk(uri);
            }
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
        self.moved = true;
        for (home, program) in &mut self.programs {
            if let Home::Folder(folder) = home
                && let Some(name) = uri::below(folder, &path)
            {
                program.load(folder, name);
            }
        }
    }

    /// Opens the documents again that belong to another program now: those behind a symlink that a file took the place of, or the
    /// other way round. The link may be a folder above them.
    fn place_again(&mut self) {
        for uri in self.documents.keys().cloned().collect::<Vec<_>>() {
            let home = self.place(&uri).0;
            if let Some(open) = self.documents.get(&uri).filter(|open| open.home != home) {
                let (version, text) = (open.version.clone(), open.buffer.text.clone());
                self.close(&uri);
                self.open(uri, version, text);
            }
        }
    }

    /// Whether [`Workspace::work`] has something to do.
    pub(super) fn is_busy(&self) -> bool {
        let is_busy = |p: &Program| p.changed || !p.queue.is_empty() || !p.unsearched.is_empty() || p.is_worn(self.spare_rows);
        self.moved || self.review || self.programs.values().any(is_busy)
    }

    /// Does the next piece of what there is to do, so that messages can be handled between two: what a person waits for
    /// first. Returns false if a check was stopped, and lines for the client's log.
    pub(super) fn work(&mut self, go_on: &(dyn Fn() -> bool + Sync), out: &mut Vec<Json>) -> (bool, Vec<String>) {
        if std::mem::take(&mut self.moved) {
            self.place_again();
        }
        if std::mem::take(&mut self.review) {
            // Files that no program has any more, as after a document on its own is closed.
            let gone: Vec<String> = self.told.keys().filter(|uri| !self.has(uri)).cloned().collect();
            for uri in gone {
                self.told.remove(&uri);
                out.push(publish(&uri, None, Json::Array(Vec::new())));
            }
        }
        // While folders are read, only for what is open: all is checked once they are.
        let waits = |p: &Program| p.open.values().any(|uri| self.documents.get(uri).is_some_and(|o| o.untold));
        let next = self.programs.iter().find(|(_, p)| p.changed && (p.unsearched.is_empty() || waits(p)));
        if let Some(home) = next.map(|(home, _)| home.clone()) {
            return self.check(&home, go_on, out);
        }
        if let Some(home) = self.programs.iter().find(|(_, p)| !p.changed && !p.queue.is_empty()).map(|(home, _)| home.clone()) {
            self.tell(&home, AT_ONCE, out);
            return (true, Vec::new());
        }
        for (home, program) in &mut self.programs {
            if let Home::Folder(folder) = home
                && let Some(next) = program.unsearched.pop()
            {
                // What was there before the folders changed, and isn't now.
                self.review |= program.unsearched.is_empty();
                return (true, program.search(folder, &next));
            }
        }
        if let Some(program) = self.programs.values_mut().find(|p| p.is_worn(self.spare_rows)) {
            program.renew();
        }
        (true, Vec::new())
    }

    /// Checks a program, tells what is wrong with its open documents, and leaves its other files for later.
    fn check(&mut self, home: &Home, go_on: &(dyn Fn() -> bool + Sync), out: &mut Vec<Json>) -> (bool, Vec<String>) {
        self.update(home);
        let Some(program) = self.programs.get_mut(home) else { return (true, Vec::new()) };
        let before = program.partly;
        if !program.check(go_on) {
            return (false, Vec::new());
        }
        let partly = program.partly.filter(|_| program.partly != before);
        let (mut first, mut open) = (VecDeque::new(), Vec::new());
        for (name, uri) in &program.open {
            if self.documents.get(uri).is_some_and(|o| o.untold) { first.push_back(name.clone()) } else { open.push(name.clone()) }
        }
        first.extend(open);
        let count = first.len();
        if let (Home::Folder(folder), true) = (home, program.unsearched.is_empty()) {
            let view = program.db.sync();
            let mut others: BTreeSet<String> = program.unreadable.keys().cloned().collect();
            others.extend(program.faults.chunk_by(|a, b| a.file == b.file).filter_map(|f| Some(view.path(f.first()?.file).to_string())));
            let bare = |&&f: &&FileId| view.parse_file(f).is_some_and(|p| p.tree.is_none());
            others.extend(view.files().iter().filter(bare).map(|&f| view.path(f).to_string()));
            others.extend(self.told.keys().filter_map(|uri| uri::below(folder, &uri::to_path(uri)?)));
            others.retain(|name| !program.open.contains_key(name));
            // Those after the last one that was looked at come first, so that each has its turn however often this starts over.
            let from = others.split_off(&program.last);
            first.extend(from.into_iter().chain(others));
        }
        program.queue = first;
        self.tell(home, count, out);
        let folder = if let Home::Folder(folder) = home { folder.display().to_string() } else { "a file of its own".into() };
        (true, partly.map(|why| format!("{folder}: names and types were not checked: {why}")).into_iter().collect())
    }

    /// Looks at the next files of a program's queue, and tells the client what is wrong with each that has other problems
    /// than it was told, or that is open and was edited.
    fn tell(&mut self, home: &Home, count: usize, out: &mut Vec<Json>) {
        let Some(program) = self.programs.get_mut(home) else { return };
        let names: Vec<String> = program.queue.drain(..count.min(program.queue.len())).collect();
        let view = program.db.sync();
        let (open, documents) = (&program.open, &self.documents);
        let mut places = Places { view, home, open, documents, encoding: self.encoding, found: HashMap::new() };
        let mut heard = Vec::new();
        for name in names {
            let uri = places.uri(&name);
            let document = open.get(&name).and_then(|uri| self.documents.get(uri));
            if document.is_none() && self.documents.contains_key(&uri) {
                // Open, but in a program of its own: what is on disk says nothing about it.
                continue;
            }
            let diagnostics = match (program.unreadable.get(&name), view.file(&name)) {
                (Some(Unreadable { problem, before }), _) => {
                    let range = Locator::of(before, self.encoding).range(problem.span.start as usize, problem.span.end as usize);
                    Json::Array(vec![Json::object(diagnostic(range, problem.code, &problem.message))])
                }
                (None, Some(file)) => places.diagnostics(file, &program.faults, &mut program.near, self.client),
                (None, None) => Json::Array(Vec::new()),
            };
            let is_right = diagnostics.as_array().is_none_or(<[Json]>::is_empty);
            let hash = (!is_right).then(|| hash_str(&diagnostics.to_string()));
            if document.is_some_and(|o| o.untold) || self.told.get(&uri) != hash.as_ref() {
                let version = document.map(|o| o.version.clone()).filter(|v| self.client.versions && *v != Json::Null);
                out.push(publish(&uri, version, diagnostics));
            }
            if document.is_none() {
                program.last = name;
            }
            match hash {
                Some(hash) => _ = self.told.insert(uri.clone(), hash),
                None => _ = self.told.remove(&uri),
            }
            heard.push(uri);
        }
        for uri in heard {
            if let Some(open) = self.documents.get_mut(&uri) {
                open.untold = false;
            }
        }
    }

    /// Brings the document's program up to date and asks the feature.
    pub(super) fn ask(&mut self, feature: &Feature, uri: &str, params: &Json, cancel: &Cancel) -> Result<Json, Failure> {
        let not_open = || Failure::new(wire::INVALID_PARAMS, format!("{uri} is not open"));
        let home = self.documents.get(uri).ok_or_else(not_open)?.home.clone();
        self.update(&home);
        let open = self.documents.get(uri).ok_or_else(not_open)?;
        let program = self.programs.get_mut(&home).ok_or_else(not_open)?;
        let file = program.db.sync().file(&open.name).ok_or_else(not_open)?;
        let mut document = Document {
            file,
            uri,
            version: &open.version,
            whole: program.is_whole(),
            checked: !program.changed,
            db: &mut program.db,
            text: &open.buffer.text,
            lines: &open.buffer.lines,
            encoding: self.encoding,
            client: self.client,
            cancel,
        };
        // It may try something, but takes it back, so what was found is still right.
        (feature.run)(&mut document, params)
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder's program of files that aren't open, each with an error, as if they were read from disk.
    fn twenty_wrong_files() -> (Workspace, Home) {
        let mut workspace = Workspace::new(Encoding::Utf8, Client { actions: true, ..Client::default() });
        let mut program = Program { changed: true, ..Program::default() };
        for i in 10..30 {
            let name = format!("f{i}.rok");
            program.db.set_source(&name, format!("fn g{i}(_: u64) {{ x{i}; }}\nfn f{i}() {{ let a = 0; g{i}(a); }}\n")).unwrap();
            program.on_disk.insert(name);
        }
        let home = Home::Folder("/nowhere".into());
        workspace.programs.insert(home.clone(), program);
        (workspace, home)
    }

    /// Checks come faster than all files can be told of. Those that weren't have the next turn.
    #[test]
    fn every_file_has_its_turn_when_checks_start_over() {
        let (mut workspace, home) = twenty_wrong_files();
        let mut out = Vec::new();
        for _ in 0..3 {
            workspace.programs.get_mut(&home).unwrap().changed = true;
            // The check, and one look at some of the files.
            workspace.work(&|| true, &mut out);
            workspace.work(&|| true, &mut out);
        }
        assert_eq!((workspace.told.len(), out.len()), (20, 20));
    }

    /// A request that tries fixes, while files are still to be told of, changes nothing of what they are told.
    #[test]
    fn fixes_tried_between_two_files_change_no_diagnostic() {
        let told = |ask: bool| {
            let (mut workspace, _) = twenty_wrong_files();
            let uri = "file:///nowhere/f29.rok";
            let text = "fn g29(_: u64) { x29; }\nfn f29() { let a = 0; g29(a); }\n";
            workspace.open(uri.into(), Json::Null, text.into());
            let (mut out, mut preferred) = (Vec::new(), 0);
            while workspace.is_busy() {
                workspace.work(&|| true, &mut out);
                if ask {
                    let params =
                        crate::cli::json::parse(r#"{"range":{"start":{"line":1,"character":26},"end":{"line":1,"character":26}}}"#);
                    let feature = super::super::features::FEATURES.iter().find(|f| f.method == "textDocument/codeAction").unwrap();
                    let answer = workspace.ask(feature, uri, &params.unwrap(), &Cancel::default()).unwrap();
                    preferred += usize::from(answer.to_string().contains("isPreferred"));
                }
            }
            (out.iter().map(Json::to_string).collect::<Vec<_>>(), preferred)
        };
        let ((asked, preferred), (plain, _)) = (told(true), told(false));
        assert_eq!((asked.len(), preferred), (20, 4), "a check and three looks at some files");
        assert_eq!(asked, plain);
    }
}
