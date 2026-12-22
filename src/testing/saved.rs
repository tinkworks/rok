//! The failures saved for one property: a text file that people read and `rok test` replays first.
//!
//! An entry has the case as text beside the choices it came from. The choices are what is replayed, and the text
//! says whether they still give the same case after the property's types changed. A hash of both tells that from an
//! entry that was damaged.
//!
//! The file is in Git, so it is the same whoever finds a failure and when: entries are sorted, nothing in one
//! depends on the run, and comments stay.

use std::cell::RefCell;
use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use super::run::Found;
use super::tape;
use super::{Failure, hash};

const FIRST_LINE: &str = "rok saved failures 1";

/// The folder beside the project file that has all saved failures.
pub const DIR: &str = "rok-failures";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Saved {
    /// The property's full name, such as `bank::transfer_keeps_total`.
    pub property: String,
    /// Sorted by their case, unless someone moved them.
    pub entries: Vec<Entry>,
    /// Comments up to the property's name, and those after the last failure.
    top: Vec<String>,
    bottom: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub case: String,
    pub failure: Failure,
    pub tape: Vec<tape::Entry>,
    /// The comments above it, each with its `#`.
    comments: Vec<String>,
}

/// Why a file can't be used, and the line. Its failures weren't replayed then, so this must not pass as a success.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unreadable {
    pub line: usize,
    pub why: &'static str,
}

impl Entry {
    /// Of what is replayed. The failure's text may be edited: it is only for people.
    fn hash(&self) -> String {
        format!("{:016x}", hash(&format!("{}\n{}", escape(&self.case), tape::to_text(&self.tape))))
    }
}

impl Saved {
    pub fn new(property: &str) -> Self {
        Self { property: property.to_owned(), entries: Vec::new(), top: Vec::new(), bottom: Vec::new() }
    }

    /// Where the failures of `property` are, in the project in the folder `project`. With `.txt`, because a property
    /// `bank::o` would else have a file `bank.o`, which many projects tell Git to ignore.
    pub fn path(project: &Path, property: &str) -> PathBuf {
        project.join(DIR).join(file_stem(property) + ".txt")
    }

    /// Adds a failure at its place in the order, unless the same case is there.
    pub fn add(&mut self, found: &Found) {
        let key = |case: &str, tape: &[tape::Entry]| (case.to_owned(), tape::to_text(tape));
        let new = key(&found.case, &found.tape);
        if self.entries.iter().any(|e| key(&e.case, &e.tape) == new) {
            return;
        }
        let at = self.entries.iter().position(|e| key(&e.case, &e.tape) > new).unwrap_or(self.entries.len());
        let (case, failure, tape) = (found.case.clone(), found.failure.clone(), found.tape.clone());
        self.entries.insert(at, Entry { case, failure, tape, comments: Vec::new() });
    }

    pub fn to_text(&self) -> String {
        let comments = |lines: &[String]| lines.iter().fold(String::new(), |out, line| out + line + "\n");
        let mut out = format!("{FIRST_LINE}\n{}property {}\n", comments(&self.top), escape(&self.property));
        for entry in &self.entries {
            let Failure { place, message } = &entry.failure;
            let (case, place, message) = (escape(&entry.case), escape(place), escape(message));
            let (above, tape, hash) = (comments(&entry.comments), tape::to_text(&entry.tape), entry.hash());
            out += &format!("\n{above}case {case}\nfailed {message}\nat {place}\nchoices {tape}\nhash {hash}\n");
        }
        if !self.bottom.is_empty() {
            out += &format!("\n{}", comments(&self.bottom));
        }
        out
    }

    /// Reads what `to_text` wrote for `property`. Blank lines don't count, and lines that start with `#` are comments.
    pub fn from_text(property: &str, text: &str) -> Result<Self, Unreadable> {
        // Those since the last failure.
        let comments = RefCell::new(Vec::new());
        let mut lines = text.lines().enumerate().map(|(i, l)| (i + 1, l.trim_end())).filter(|(_, l)| {
            if l.starts_with('#') {
                comments.borrow_mut().push((*l).to_owned());
            }
            !l.is_empty() && !l.starts_with('#')
        });
        let end = text.lines().count();
        if lines.next().is_none_or(|(_, l)| l != FIRST_LINE) {
            return Err(Unreadable { line: 1, why: "not a file of saved failures that this version of rok reads" });
        }
        let field = |line: Option<(usize, &str)>, name: &str| {
            let (number, line) = line.ok_or(Unreadable { line: end, why: "the file ends in the middle of a failure" })?;
            let value = line.strip_prefix(name).filter(|v| v.is_empty() || v.starts_with(' ')).and_then(|v| unescape(v.trim_start()));
            value.map(|v| (number, v)).ok_or(Unreadable { line: number, why: "not the line expected here" })
        };
        let (line, name) = field(lines.next(), "property")?;
        if name != property {
            return Err(Unreadable { line, why: "the failures of another property" });
        }
        let mut saved = Self::new(property);
        saved.top = comments.take();
        while let Some(first) = lines.next() {
            let (_, case) = field(Some(first), "case")?;
            let (_, message) = field(lines.next(), "failed")?;
            let (_, place) = field(lines.next(), "at")?;
            let (line, choices) = field(lines.next(), "choices")?;
            let tape = tape::from_text(&choices).ok_or(Unreadable { line, why: "not a list of choices" })?;
            let (line, hash) = field(lines.next(), "hash")?;
            let entry = Entry { case, failure: Failure { place, message }, tape, comments: comments.take() };
            if hash != entry.hash() {
                return Err(Unreadable { line, why: "the case or its choices were changed after they were saved" });
            }
            saved.entries.push(entry);
        }
        saved.bottom = comments.take();
        Ok(saved)
    }

    /// Reads the file at `path`: no file is no failures, and one that can't be used is an error.
    pub fn load(property: &str, path: &Path) -> io::Result<Self> {
        match fs::read_to_string(path) {
            Ok(text) => Self::from_text(property, &text)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("line {}: {}", e.line, e.why))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::new(property)),
            Err(e) => Err(e),
        }
    }

    /// Writes the file whole: a run that is killed leaves the old one. Of two runs of one property at once, the last
    /// one wins; the next run finds the other's failure again, as it has the same cases.
    pub fn store(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let (temporary, mut file) = create_temporary(path)?;
        let written = file.write_all(self.to_text().as_bytes());
        drop(file);
        let written = written.and_then(|()| fs::rename(&temporary, path));
        if written.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        written
    }
}

/// A new file beside `path` that no other writer has: not another thread, nor another process, also one with the
/// same number in another container.
fn create_temporary(path: &Path) -> io::Result<(PathBuf, File)> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    loop {
        let nth = NEXT.fetch_add(1, Ordering::Relaxed);
        let mut name = path.as_os_str().to_owned();
        name.push(format!(".{}.{nth}.tmp", std::process::id()));
        let temporary = PathBuf::from(name);
        match File::create_new(&temporary) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            created => return created.map(|file| (temporary, file)),
        }
    }
}

/// A file name for a property that no other property has, also where `A` and `a` are the same name:
/// `bank::keepsTotal` is `bank.keeps=t=otal`.
pub fn file_stem(property: &str) -> String {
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

    fn sample() -> Saved {
        let entry = |case: &str, message: &str, choices: &str| Entry {
            case: case.into(),
            failure: Failure { place: "bank.rok:12".into(), message: message.into() },
            tape: tape::from_text(choices).unwrap(),
            comments: Vec::new(),
        };
        Saved {
            entries: vec![
                entry("from = Account { balance: 0 }, amount = 1", "assertion failed: total == before", "((0 0)) (1)"),
                entry("", " two\nlines \\n\r\u{85}# ", ""),
            ],
            ..Saved::new("bank::keeps_total")
        }
    }

    #[test]
    fn a_file_reads_back_as_it_was_written() {
        let saved = sample();
        let text = saved.to_text();
        assert!(text.starts_with(
            "rok saved failures 1\nproperty bank::keeps_total\n\ncase from = Account { balance: 0 }, amount = 1\n\
             failed assertion failed: total == before\nat bank.rok:12\nchoices ((0 0)) (1)\nhash 2135f037af1e8e6f\n"
        ));
        assert_eq!(Saved::from_text(&saved.property, &text), Ok(saved.clone()));
        // As an editor or Git on Windows may leave it.
        let edited = format!("{}\n", text.replace('\n', "\r\n"));
        assert_eq!(Saved::from_text(&saved.property, &edited), Ok(saved));
    }

    fn found(case: &str, choices: &str) -> Found {
        let failure = Failure { place: "p.rok:1".into(), message: "wrong".into() };
        let tape = tape::from_text(choices).unwrap();
        Found { case: case.into(), failure, tape, saved: None, shrink_runs: 0, shrunk: true }
    }

    #[test]
    fn the_order_of_finding_failures_leaves_no_trace() {
        let all = [found("a = 1", "(1)"), found("a = 2", "(2)"), found("a = 3", "(3)")];
        let text = |order: [usize; 5]| {
            let mut saved = Saved::new("p");
            for nth in order {
                saved.add(&all[nth]);
            }
            saved.to_text()
        };
        assert_eq!(text([0, 1, 2, 0, 1]), text([2, 1, 0, 0, 2]));
        assert_eq!(text([0, 1, 2, 0, 1]).matches("case").count(), 3);
    }

    #[test]
    fn adding_a_failure_changes_nothing_else_in_the_file() {
        let mut saved = Saved::new("p");
        saved.add(&found("a = 1", "(1)"));
        saved.add(&found("a = 3", "(3)"));
        let text = saved.to_text();
        let text = text.replacen("property", "# From the old bank.\nproperty", 1).replacen("case a = 3", "# See #12.\ncase a = 3", 1);
        let text = text.replacen("failed wrong", "failed in a way we explain here", 1) + "\n# The end.\n";
        let mut saved = Saved::from_text("p", &text).unwrap();
        assert_eq!(saved.to_text(), text);
        saved.add(&found("a = 2", "(2)"));
        let new = "case a = 2\nfailed wrong\nat p.rok:1\nchoices (2)\nhash ";
        let with = saved.to_text();
        let (before, after) = with.split_once(new).unwrap();
        // The rest of the hash's line, and the blank one.
        assert_eq!(format!("{before}{}", &after[18..]), text);
    }

    #[test]
    fn a_damaged_file_is_an_error_at_its_line() {
        let text = sample().to_text();
        let read = |text: &str| Saved::from_text("bank::keeps_total", text).map_err(|e| e.line);
        for (from, to, line) in [
            ("failures 1", "failures 2", 1),
            ("bank::", "shop::", 2),
            ("case from", "cases from", 4),
            ("(1)", "(1", 7),
            // Still choices, but not the ones that were saved.
            ("(1)", "(2)", 8),
            ("choices ((0 0)) (1)", "choices ((0 0))", 8),
            ("amount = 1", "amount = 2", 8),
            ("hash ", "hash 0", 8),
            ("\nat bank.rok:12", "", 6),
            ("failed assertion", "failed \\q", 5),
        ] {
            assert_eq!(read(&text.replacen(from, to, 1)), Err(line), "{from}");
        }
        assert_eq!(read(""), Err(1));
        // Cut anywhere, it is an error or has whole failures.
        for cut in (0..text.len()).filter(|i| text.is_char_boundary(*i)) {
            if let Ok(saved) = read(&text[..cut]) {
                assert!(sample().entries.starts_with(&saved.entries), "{cut}");
            }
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
        assert_eq!(Saved::path(Path::new("shop"), "bank::o"), Path::new("shop").join("rok-failures").join("bank.o.txt"));
    }
}
