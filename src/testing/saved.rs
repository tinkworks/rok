//! The failures saved for a property: small text files that people read and `rok test` replays first.
//!
//! A file has the case as text beside the choices it came from. The choices are what is replayed, and the text says
//! whether they still give the same case after the property's types changed. A hash of both tells that from a file
//! that was damaged.
//!
//! Each failure has a file of its own, named by a hash of its text and never written again. So two runs, or two
//! branches in Git, that save at once can't lose or change each other's: they write different files, or the same one.
//!
//! A run lists the folder once, as a [`Folder`], and reads a property's files when it asks for them. A file that a
//! person renamed is found by the property named inside. What no property gets is in [`Folder::unused`], so that no
//! failure is left out without a word.

use std::collections::{BTreeMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::{self, File};
use std::hash::{BuildHasher as _, RandomState};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::run::Found;
use super::tape;
use super::{Failure, hash};

const FIRST_LINE: &str = "rok saved failure 1";

/// The folder beside the project file that has all saved failures.
pub const DIR: &str = "rok-failures";

/// How old a temporary file is before it counts as one that a killed run left. A run needs its own for a moment only,
/// and one that was stopped for longer than this makes another.
const LEFT: Duration = Duration::from_mins(1);

/// The longest start of a file name, in bytes. With the hash and what a temporary file adds, 41 more, it stays below
/// the 255 that file systems allow.
const LONGEST_STEM: usize = 150;

/// How much is read of a file whose name isn't one that rok gives, to see what it is.
const START: u64 = 1 << 16;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Saved {
    /// The property's full name, such as `bank::transfer_keeps_total`.
    pub property: String,
    /// Each case once, sorted by its text.
    pub entries: Vec<Entry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub case: String,
    pub failure: Failure,
    pub tape: Vec<tape::Entry>,
}

/// Why a file can't be used, and the line. Its failure wasn't replayed then, so this must not pass as a success.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unreadable {
    pub line: usize,
    pub why: &'static str,
}

impl fmt::Display for Unreadable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.why)
    }
}

impl Entry {
    /// What is replayed. Two failures with the same are one; the rest is only for people.
    fn key(&self) -> (String, String) {
        (escape(&self.case), tape::to_text(&self.tape))
    }

    pub fn to_text(&self, property: &str) -> String {
        let (case, choices) = self.key();
        let hash = hash(&format!("{case}\n{choices}"));
        let (property, place, message) = (escape(property), escape(&self.failure.place), escape(&self.failure.message));
        format!("{FIRST_LINE}\nproperty {property}\ncase {case}\nfailed {message}\nat {place}\nchoices {choices}\nhash {hash:016x}\n")
    }

    /// Reads what `to_text` wrote for `property`. Blank lines and those that start with `#` don't count.
    pub fn from_text(property: &str, text: &str) -> Result<Self, Unreadable> {
        let mut lines = text.lines().enumerate().map(|(i, l)| (i + 1, l.trim_end())).filter(|(_, l)| !l.is_empty() && !l.starts_with('#'));
        let end = text.lines().count().max(1);
        if lines.next().is_none_or(|(_, l)| l != FIRST_LINE) {
            return Err(Unreadable { line: 1, why: "not a saved failure that this version of rok reads" });
        }
        let mut field = |name: &str| {
            let (number, line) = lines.next().ok_or(Unreadable { line: end, why: "the file ends too early" })?;
            let value = line.strip_prefix(name).filter(|v| v.is_empty() || v.starts_with(' ')).and_then(|v| unescape(v.trim_start()));
            value.map(|v| (number, v)).ok_or(Unreadable { line: number, why: "not the line expected here" })
        };
        let (line, name) = field("property")?;
        if name != property {
            return Err(Unreadable { line, why: "the failure of another property" });
        }
        let (_, case) = field("case")?;
        let (_, message) = field("failed")?;
        let (_, place) = field("at")?;
        let (line, choices) = field("choices")?;
        let tape = tape::from_text(&choices).ok_or(Unreadable { line, why: "not a list of choices" })?;
        let entry = Self { case, failure: Failure { place, message }, tape };
        let (line, written) = field("hash")?;
        let (case, choices) = entry.key();
        if written != format!("{:016x}", hash(&format!("{case}\n{choices}"))) {
            return Err(Unreadable { line, why: "the case or its choices were changed after they were saved" });
        }
        match lines.next() {
            Some((line, _)) => Err(Unreadable { line, why: "more than one failure" }),
            None => Ok(entry),
        }
    }
}

impl Saved {
    pub fn new(property: &str) -> Self {
        Self { property: property.to_owned(), entries: Vec::new() }
    }

    /// Adds a failure, unless the same case is there: it may have been found with the failing line at another place.
    pub fn add(&mut self, entry: Entry) {
        if let Err(at) = self.entries.binary_search_by_key(&entry.key(), Entry::key) {
            self.entries.insert(at, entry);
        }
    }
}

/// The saved failures of a project: the names of the files, listed once for all properties of a run.
#[derive(Debug, Default)]
pub struct Folder {
    dir: PathBuf,
    /// The files with a name as [`save`] gives it, by its start, which is the property's.
    named: BTreeMap<String, Vec<String>>,
    /// Those with another name that ends in `.txt`.
    renamed: Vec<Renamed>,
    /// The other saved failures and what can't be read, with why.
    unread: Vec<String>,
}

/// A file that someone renamed or put there.
#[derive(Debug)]
struct Renamed {
    name: String,
    lowercase: String,
    /// The property named inside, if there is one.
    inside: Option<String>,
    /// Whether the name starts as that property's do.
    agrees: bool,
}

impl Renamed {
    /// Whether `property`, whose names start with `stem`, has to look at the file. If name and content say the same, only
    /// that property. Else each that it may have been of: none of them can tell that it isn't its own.
    fn concerns(&self, property: &str, stem: &str) -> bool {
        self.inside.as_deref() == Some(property) || (!self.agrees && starts_as(&self.lowercase, stem))
    }
}

impl Folder {
    /// Lists the saved failures of the project in the folder `project`. Removes the temporary files that killed runs left.
    pub fn open(project: &Path) -> io::Result<Self> {
        Self::open_on(&Disk, project)
    }

    pub(super) fn open_on(files: &dyn Files, project: &Path) -> io::Result<Self> {
        let mut folder = Self { dir: project.join(DIR), ..Self::default() };
        let mut names = match files.names(&folder.dir) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(folder),
            names => names.map_err(|e| io::Error::new(e.kind(), format!("{DIR}: {e}")))?,
        };
        names.sort();
        for name in names {
            let path = folder.dir.join(&name);
            if let Some(stem) = name.to_str().and_then(stem_of) {
                folder.named.entry(stem.to_owned()).or_default().extend(name.to_str().map(str::to_owned));
            } else if name.to_str().is_some_and(is_temporary) {
                if files.age(&path).is_ok_and(|age| age >= LEFT) {
                    let _ = files.remove(&path);
                }
            } else {
                folder.add_other(&name, files.start(&path));
            }
        }
        Ok(folder)
    }

    /// A file whose name isn't one that rok gives, with how it starts.
    fn add_other(&mut self, name: &OsStr, start: io::Result<Option<String>>) {
        let shown = name.to_string_lossy();
        let text = name.to_str().filter(|n| n.to_ascii_lowercase().ends_with(".txt"));
        match (text, start) {
            // Removed since it was listed.
            (_, Ok(None)) => {}
            (Some(name), start) => {
                let inside = start.ok().flatten().and_then(|text| property_in(&text));
                let lowercase = name.to_lowercase();
                let agrees = inside.as_ref().is_some_and(|p| starts_as(&lowercase, &file_stem(p)));
                self.renamed.push(Renamed { name: name.to_owned(), lowercase, inside, agrees });
            }
            (None, Ok(Some(text))) => {
                // Anything else, such as a README, is the project's own.
                if text.lines().any(|line| line.trim_end() == FIRST_LINE) {
                    self.unread.push(format!("{DIR}/{shown}: a saved failure that didn't run: its name has to end in `.txt`"));
                }
            }
            (None, Err(e)) => self.unread.push(format!("{DIR}/{shown}: {e}")),
        }
    }

    /// Reads the saved failures of `property`. One that can't be used is an error, and so is one that may be the
    /// property's and may not.
    pub fn of(&self, property: &str) -> io::Result<Saved> {
        self.of_on(&Disk, property)
    }

    pub(super) fn of_on(&self, files: &dyn Files, property: &str) -> io::Result<Saved> {
        let mut saved = Saved::new(property);
        let stem = file_stem(property);
        let own = self.named.get(&stem).into_iter().flatten();
        let mut names: Vec<&String> = own.chain(self.renamed.iter().filter(|r| r.concerns(property, &stem)).map(|r| &r.name)).collect();
        // For the same case found twice, it is always the same text that is shown.
        names.sort();
        for name in names {
            let bad = |why: String| io::Error::new(io::ErrorKind::InvalidData, format!("{DIR}/{name}: {why}"));
            let text = files.read(&self.dir.join(name)).map_err(|e| io::Error::new(e.kind(), format!("{DIR}/{name}: {e}")))?;
            // One that was deleted since the folder was listed is one that someone removed.
            let Some(text) = text else { continue };
            let entry = Entry::from_text(property, &text).map_err(|e| bad(e.to_string()))?;
            if !starts_as(&name.to_lowercase(), &stem) {
                return Err(bad(format!("has a failure of `{property}`, so its name has to start with `{stem}.`")));
            }
            saved.add(entry);
        }
        Ok(saved)
    }

    /// The files that none of `properties`, all that the project has, gets from [`Folder::of`], each with why, sorted.
    /// Their failures didn't run, so a run has to report them.
    pub fn unused(&self, properties: &[&str]) -> Vec<String> {
        let stems: Vec<(&str, String)> = properties.iter().map(|&p| (p, file_stem(p))).collect();
        let known: HashSet<&str> = stems.iter().map(|(_, stem)| stem.as_str()).collect();
        let named = self.named.iter().filter(|(stem, _)| !known.contains(stem.as_str())).flat_map(|(_, names)| names);
        let renamed = self.renamed.iter().filter(|r| !stems.iter().any(|(p, stem)| r.concerns(p, stem))).map(|r| &r.name);
        let mut all: Vec<String> =
            named.chain(renamed).map(|name| format!("{DIR}/{name}: belongs to no property, so it didn't run")).collect();
        all.extend(self.unread.iter().cloned());
        all.sort();
        all
    }
}

impl From<&Found> for Entry {
    fn from(found: &Found) -> Self {
        Self { case: found.case.clone(), failure: found.failure.clone(), tape: found.tape.clone() }
    }
}

/// Saves a failure of `property` in a file of its own, whole or not at all. A file that is there stays as it is: it
/// has the same failure, maybe with a comment.
pub fn save(project: &Path, property: &str, entry: &Entry) -> io::Result<()> {
    save_on(&Disk, project, property, entry)
}

pub(super) fn save_on(files: &dyn Files, project: &Path, property: &str, entry: &Entry) -> io::Result<()> {
    // A try fails only if this run was stopped for longer than `LEFT` and another one started.
    const TRIES: u32 = 100;
    let text = entry.to_text(property);
    // With `.txt`, because many projects tell Git to ignore names such as `bank.o` or `build`.
    let name = format!("{}.{:016x}.txt", file_stem(property), hash(&text));
    let dir = project.join(DIR);
    let path = dir.join(&name);
    let mut last = Ok(());
    for _ in 0..TRIES {
        files.create_dir(&dir)?;
        if let Some(there) = files.read(&path).map_err(|e| io::Error::new(e.kind(), format!("{DIR}/{name}: {e}")))? {
            // Saying that it is saved when the file has something else would lose it.
            let why = match Entry::from_text(property, &there) {
                Ok(there) if there.key() == entry.key() => return Ok(()),
                Ok(_) => "has another failure".to_owned(),
                Err(e) => e.to_string(),
            };
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("{DIR}/{name}: {why}")));
        }
        let temporary = dir.join(format!("{name}.{:016x}.tmp", files.unique()));
        last = files.write_new(&temporary, &text).and_then(|()| {
            files.rename(&temporary, &path).inspect_err(|_| {
                let _ = files.remove(&temporary);
            })
        });
        // Not found: a run that started took the temporary file for one that was left.
        if !matches!(&last, Err(e) if matches!(e.kind(), io::ErrorKind::AlreadyExists | io::ErrorKind::NotFound)) {
            break;
        }
    }
    last
}

/// What saving and reading ask of the file system, so that `saved_model.rs` can try the orders in which runs do it.
pub(super) trait Files {
    fn create_dir(&self, dir: &Path) -> io::Result<()>;
    fn names(&self, dir: &Path) -> io::Result<Vec<OsString>>;
    /// The text of a file, or `None` if nothing has that name.
    fn read(&self, path: &Path) -> io::Result<Option<String>>;
    /// The first `START` bytes at most, with a sign for each that is no text.
    fn start(&self, path: &Path) -> io::Result<Option<String>>;
    /// How long ago a file was written. An error if that is in the future, as after the clock was set back.
    fn age(&self, path: &Path) -> io::Result<Duration>;
    /// Writes a file that isn't there yet, to the disk, and leaves none if it can't.
    fn write_new(&self, path: &Path, text: &str) -> io::Result<()>;
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;
    fn remove(&self, path: &Path) -> io::Result<()>;
    /// A number that no other temporary file has.
    fn unique(&self) -> u64;
}

struct Disk;

impl Disk {
    /// Opens a file: a folder or a pipe with such a name is an error, and not something to wait for.
    fn open(path: &Path) -> io::Result<Option<File>> {
        match fs::metadata(path) {
            Ok(m) if m.is_file() => File::open(path).map(Some),
            Ok(_) => Err(io::Error::other("not a file")),
            // A link to nothing isn't a file that was removed.
            // A file that another run just saved isn't one either.
            Err(e) if e.kind() == io::ErrorKind::NotFound && !is_link(path) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

fn is_link(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink())
}

impl Files for Disk {
    fn create_dir(&self, dir: &Path) -> io::Result<()> {
        fs::create_dir_all(dir)
    }

    fn names(&self, dir: &Path) -> io::Result<Vec<OsString>> {
        match fs::read_dir(dir) {
            // A link to nothing, as when a disk isn't there, isn't a project without saved failures.
            Err(e) if e.kind() == io::ErrorKind::NotFound && is_link(dir) => Err(io::Error::other("a link to nothing")),
            files => files?.map(|file| Ok(file?.file_name())).collect(),
        }
    }

    fn read(&self, path: &Path) -> io::Result<Option<String>> {
        Self::open(path)?.map(io::read_to_string).transpose()
    }

    fn start(&self, path: &Path) -> io::Result<Option<String>> {
        let Some(file) = Self::open(path)? else { return Ok(None) };
        let mut bytes = Vec::new();
        file.take(START).read_to_end(&mut bytes)?;
        Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
    }

    fn age(&self, path: &Path) -> io::Result<Duration> {
        fs::symlink_metadata(path)?.modified()?.elapsed().map_err(io::Error::other)
    }

    fn write_new(&self, path: &Path, text: &str) -> io::Result<()> {
        let mut file = File::create_new(path)?;
        let written = file.write_all(text.as_bytes()).and_then(|()| file.sync_all());
        drop(file);
        written.inspect_err(|_| {
            let _ = fs::remove_file(path);
        })
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        fs::rename(from, to)
    }

    fn remove(&self, path: &Path) -> io::Result<()> {
        fs::remove_file(path)
    }

    fn unique(&self) -> u64 {
        // Not the process's number: another container may have the same one. The standard library's keys are random.
        RandomState::new().hash_one(std::process::id())
    }
}

/// The start of a property's file names, which no other property has, also where `A` and `a` are the same name:
/// `bank::keepsTotal` is `bank.keeps=t=otal`. One that would be too long is cut, and ends with a hash of the whole
/// name: `=h0123456789abcdef=`, which no other one has in it.
fn file_stem(property: &str) -> String {
    let mut out = String::new();
    // Where the last piece ends that leaves room for the hash.
    let mut cut = 0;
    for (nth, part) in property.split("::").enumerate() {
        if nth > 0 {
            out.push('.');
        }
        for c in part.chars() {
            if out.len() <= LONGEST_STEM - 19 {
                cut = out.len();
            }
            match c {
                'a'..='z' | '0'..='9' | '_' => out.push(c),
                'A'..='Z' => out += &format!("={}=", c.to_ascii_lowercase()),
                _ => out += &format!("=u{:x}=", u32::from(c)),
            }
        }
    }
    if out.len() > LONGEST_STEM {
        out.truncate(cut);
        out += &format!("=h{:016x}=", hash(property));
    }
    out
}

/// Whether a file name in lower case starts as those of the property do whose names start with `stem`.
fn starts_as(name: &str, stem: &str) -> bool {
    name.strip_prefix(stem).is_some_and(|rest| rest.starts_with('.'))
}

fn is_hash(text: &str) -> bool {
    text.len() == 16 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The start of a file name as [`save`] gives it, and `None` for any other, such as one with a start that isn't cut though it
/// is too long, as rok once gave it.
fn stem_of(name: &str) -> Option<&str> {
    let (stem, hash) = name.strip_suffix(".txt")?.rsplit_once('.')?;
    let plain = stem.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'=' | b'.'));
    (is_hash(hash) && plain && !stem.is_empty() && stem.len() <= LONGEST_STEM).then_some(stem)
}

fn is_temporary(name: &str) -> bool {
    let parts = name.strip_suffix(".tmp").and_then(|name| name.rsplit_once('.'));
    parts.is_some_and(|(name, unique)| is_hash(unique) && stem_of(name).is_some())
}

/// The property that a file names, which may be damaged elsewhere.
fn property_in(text: &str) -> Option<String> {
    text.lines().find_map(|line| unescape(line.strip_prefix("property ")?.trim()))
}

/// Keeps a text on one line, and its spaces at the ends.
fn escape(text: &str) -> String {
    let mut out = String::new();
    for (i, c) in text.char_indices() {
        let edge = i == 0 || i + c.len_utf8() == text.len();
        match c {
            '\\' => out += "\\\\",
            '\n' => out += "\\n",
            c if c.is_control() || (edge && c.is_whitespace()) => out += &format!("\\u{{{:x}}}", u32::from(c)),
            c => out.push(c),
        }
    }
    out
}

fn unescape(text: &str) -> Option<String> {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('\\') {
        out += before;
        rest = if let Some(after) = after.strip_prefix('\\') {
            out.push('\\');
            after
        } else if let Some(after) = after.strip_prefix('n') {
            out.push('\n');
            after
        } else {
            let (hex, after) = after.strip_prefix("u{")?.split_once('}')?;
            out.push(char::from_u32(u32::from_str_radix(hex, 16).ok()?)?);
            after
        };
    }
    Some(out + rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAME: &str = "bank::keeps_total";

    fn sample() -> Entry {
        Entry {
            case: "from = Account { balance: 0 }, amount = 1".into(),
            failure: Failure { place: "bank.rok:12".into(), message: "assertion failed: total == before".into() },
            tape: tape::from_text("((0 0)) (1)").unwrap(),
        }
    }

    #[test]
    fn a_file_reads_back_as_it_was_written() {
        let text = sample().to_text(NAME);
        assert_eq!(
            text,
            "rok saved failure 1\nproperty bank::keeps_total\ncase from = Account { balance: 0 }, amount = 1\n\
             failed assertion failed: total == before\nat bank.rok:12\nchoices ((0 0)) (1)\nhash 2135f037af1e8e6f\n"
        );
        assert_eq!(Entry::from_text(NAME, &text), Ok(sample()));
        // With a comment, and as an editor or Git on Windows may leave it.
        let edited = format!("# why\n{}\n", text.replace('\n', "\r\n"));
        assert_eq!(Entry::from_text(NAME, &edited), Ok(sample()));
        let message = " two\nlines \\n\r\u{85}# ".to_owned();
        let odd = Entry { case: String::new(), failure: Failure { place: String::new(), message }, tape: Vec::new() };
        assert_eq!(Entry::from_text(NAME, &odd.to_text(NAME)), Ok(odd));
    }

    #[test]
    fn the_same_case_is_one_wherever_the_failing_line_is() {
        let mut moved = sample();
        moved.failure = Failure { place: "bank.rok:14".into(), message: "another text".into() };
        let mut other = sample();
        other.case = "another".into();
        let mut saved = Saved::new(NAME);
        for entry in [&sample(), &moved, &other, &moved, &other] {
            saved.add(entry.clone());
        }
        assert_eq!(saved.entries, [other, sample()]);
    }

    #[test]
    fn a_damaged_file_is_an_error_at_its_line() {
        let text = sample().to_text(NAME);
        let read = |text: &str| Entry::from_text(NAME, text).map_err(|e| e.line);
        for (from, to, line) in [
            ("failure 1", "failure 2", 1),
            ("bank::", "shop::", 2),
            ("case from", "cases from", 3),
            ("failed assertion", "failed \\q", 4),
            ("\nat bank.rok:12", "", 5),
            ("(1)", "(1", 6),
            // Still choices, but not the ones that were saved.
            ("(1)", "(2)", 7),
            ("choices ((0 0)) (1)", "choices ((0 0))", 7),
            ("amount = 1", "amount = 2", 7),
            ("hash ", "hash 0", 7),
            // What Git leaves when two branches edited one file.
            ("failed", "<<<<<<< ours\nfailed", 4),
        ] {
            assert_eq!(read(&text.replacen(from, to, 1)), Err(line), "{from}");
        }
        assert_eq!(read(&(text.clone() + &text)), Err(8));
        // Cut anywhere: only the last line's end may be missing.
        for cut in (0..text.len() - 1).filter(|i| text.is_char_boundary(*i)) {
            assert!(read(&text[..cut]).is_err(), "{cut}");
        }
    }

    #[test]
    fn properties_have_their_own_file_names() {
        let names = ["a::b", "a_b", "a.b", "A::b", "a::B", "ab", "é", "E9", "u"];
        let stems: Vec<String> = names.iter().map(|n| file_stem(n)).collect();
        let mut unique: Vec<String> = stems.iter().map(|s| s.to_lowercase()).collect();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), names.len(), "{stems:?}");
        assert_eq!(file_stem("bank::keeps_total"), "bank.keeps_total");
        assert_eq!(file_stem("bank::keepsTotal"), "bank.keeps=t=otal");
    }
}
