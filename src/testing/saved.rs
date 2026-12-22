//! The failures saved for a property: small text files that people read and `rok test` replays first.
//!
//! A file has the case as text beside the choices it came from. The choices are what is replayed, and the text says
//! whether they still give the same case after the property's types changed. A hash of both tells that from a file
//! that was damaged.
//!
//! Each failure has a file of its own, named by a hash of its text and never written again. So two runs, or two
//! branches in Git, that save at once can't lose or change each other's: they write different files, or the same one.

use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};

use super::run::Found;
use super::tape;
use super::{Failure, hash};

const FIRST_LINE: &str = "rok saved failure 1";

/// The folder beside the project file that has all saved failures.
pub const DIR: &str = "rok-failures";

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

    /// Reads the saved failures of `property` in the project in the folder `project`. One that can't be used is an
    /// error. Removes the temporary files of runs that were killed; a run that still needs one makes it again.
    pub fn load(project: &Path, property: &str) -> io::Result<Self> {
        let mut saved = Self::new(property);
        let mut names = Vec::new();
        match fs::read_dir(project.join(DIR)) {
            Ok(dir) => {
                for file in dir {
                    names.push(file?.file_name());
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(saved),
            Err(e) => return Err(e),
        }
        // For the same case found twice, it is always the same text that is shown.
        names.sort();
        let prefix = file_stem(property) + ".";
        for name in names.iter().filter_map(|n| n.to_str()) {
            let path = project.join(DIR).join(name);
            let Some(rest) = name.strip_prefix(&prefix) else { continue };
            if rest.strip_suffix(".tmp").is_some() {
                let _ = fs::remove_file(path);
            } else if rest.strip_suffix(".txt").is_some_and(|rest| !rest.contains('.')) {
                let bad = |why: String| io::Error::new(io::ErrorKind::InvalidData, format!("{DIR}/{name}: {why}"));
                let text = fs::read_to_string(&path).map_err(|e| io::Error::new(e.kind(), format!("{DIR}/{name}: {e}")))?;
                saved.add(Entry::from_text(property, &text).map_err(|e| bad(format!("line {}: {}", e.line, e.why)))?);
            }
        }
        Ok(saved)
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
    static NEXT: AtomicU32 = AtomicU32::new(0);
    // More than enough: a try fails only if another run starts within the moment that it takes.
    const TRIES: u32 = 1_000;
    let text = entry.to_text(property);
    // With `.txt`, because many projects tell Git to ignore names such as `bank.o` or `build`.
    let name = format!("{}.{:016x}.txt", file_stem(property), hash(&text));
    let path = project.join(DIR).join(&name);
    let mut last = Ok(());
    for _ in 0..TRIES {
        fs::create_dir_all(project.join(DIR))?;
        if path.try_exists()? {
            return Ok(());
        }
        let nth = NEXT.fetch_add(1, Ordering::Relaxed);
        let temporary = project.join(DIR).join(format!("{name}.{}.{nth}.tmp", std::process::id()));
        // `create_new`: a process in another container may have this one's number.
        last = File::create_new(&temporary).and_then(|mut file| {
            let written = file.write_all(text.as_bytes()).and_then(|()| file.sync_all());
            drop(file);
            let written = written.and_then(|()| fs::rename(&temporary, &path));
            if written.is_err() {
                let _ = fs::remove_file(&temporary);
            }
            written
        });
        // Not found: a run that started took the temporary file for one that was left.
        if !matches!(&last, Err(e) if matches!(e.kind(), io::ErrorKind::AlreadyExists | io::ErrorKind::NotFound)) {
            break;
        }
    }
    last
}

/// The start of a property's file names, which no other property has, also where `A` and `a` are the same name:
/// `bank::keepsTotal` is `bank.keeps=t=otal`.
fn file_stem(property: &str) -> String {
    let mut out = String::new();
    for (nth, part) in property.split("::").enumerate() {
        if nth > 0 {
            out.push('.');
        }
        for c in part.chars() {
            match c {
                'a'..='z' | '0'..='9' | '_' => out.push(c),
                'A'..='Z' => out += &format!("={}=", c.to_ascii_lowercase()),
                _ => out += &format!("=u{:x}=", u32::from(c)),
            }
        }
    }
    out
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
