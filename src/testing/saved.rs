//! The failures saved for one property: a text file that people read and `rok test` replays first.
//!
//! An entry has the case as text beside the choices it came from. The choices are what is replayed, and the text
//! says whether they still give the same case after the property's types changed.

use std::fs;
use std::io;
use std::path::Path;

use super::Failure;
use super::run::Found;
use super::tape;

const FIRST_LINE: &str = "rok saved failures 1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Saved {
    /// The property's full name, such as `bank::transfer_keeps_total`.
    pub property: String,
    pub entries: Vec<Entry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub case: String,
    pub failure: Failure,
    pub seed: u64,
    pub tape: Vec<tape::Entry>,
}

/// Why a file can't be used, and the line. Its failures weren't replayed then, so this must not pass as a success.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unreadable {
    pub line: usize,
    pub why: &'static str,
}

impl Saved {
    pub fn new(property: &str) -> Self {
        Self { property: property.to_owned(), entries: Vec::new() }
    }

    /// Adds a failure, unless the same case is there.
    pub fn add(&mut self, found: &Found, seed: u64) {
        if self.entries.iter().any(|e| e.case == found.case && tape::to_text(&e.tape) == tape::to_text(&found.tape)) {
            return;
        }
        self.entries.push(Entry { case: found.case.clone(), failure: found.failure.clone(), seed, tape: found.tape.clone() });
    }

    pub fn to_text(&self) -> String {
        let mut out = format!("{FIRST_LINE}\nproperty {}\n", escape(&self.property));
        for entry in &self.entries {
            let Failure { place, message } = &entry.failure;
            let (case, place, message) = (escape(&entry.case), escape(place), escape(message));
            let (seed, tape) = (entry.seed, tape::to_text(&entry.tape));
            out += &format!("\ncase {case}\nfailed {message}\nat {place}\nseed {seed}\nchoices {tape}\n");
        }
        out
    }

    /// Reads what `to_text` wrote for `property`. Blank lines and those that start with `#` don't count.
    pub fn from_text(property: &str, text: &str) -> Result<Self, Unreadable> {
        let mut lines = text.lines().enumerate().map(|(i, l)| (i + 1, l.trim_end())).filter(|(_, l)| !l.is_empty() && !l.starts_with('#'));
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
        while let Some(first) = lines.next() {
            let (_, case) = field(Some(first), "case")?;
            let (_, message) = field(lines.next(), "failed")?;
            let (_, place) = field(lines.next(), "at")?;
            let (line, seed) = field(lines.next(), "seed")?;
            let seed = seed.parse().map_err(|_| Unreadable { line, why: "not a seed" })?;
            let (line, choices) = field(lines.next(), "choices")?;
            let tape = tape::from_text(&choices).ok_or(Unreadable { line, why: "not a list of choices" })?;
            saved.entries.push(Entry { case, failure: Failure { place, message }, seed, tape });
        }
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

    /// Writes the file whole: a run that is killed leaves the old one. Of two runs at once, the last one wins.
    pub fn store(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
        let written = fs::write(&temporary, self.to_text()).and_then(|()| fs::rename(&temporary, path));
        if written.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        written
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
            seed: 7,
            tape: tape::from_text(choices).unwrap(),
        };
        Saved {
            property: "bank::keeps_total".into(),
            entries: vec![
                entry("from = Account { balance: 0 }, amount = 1", "assertion failed: total == before", "((0 0)) (1)"),
                entry("", " two\nlines \\n\r\u{85}# ", ""),
            ],
        }
    }

    #[test]
    fn a_file_reads_back_as_it_was_written() {
        let saved = sample();
        let text = saved.to_text();
        assert!(text.starts_with(
            "rok saved failures 1\nproperty bank::keeps_total\n\ncase from = Account { balance: 0 }, amount = 1\n\
             failed assertion failed: total == before\nat bank.rok:12\nseed 7\nchoices ((0 0)) (1)\n"
        ));
        assert_eq!(Saved::from_text(&saved.property, &text), Ok(saved.clone()));
        // As an editor or Git on Windows may leave it.
        let edited = format!("# why\n{}\n", text.replace('\n', "\r\n"));
        assert_eq!(Saved::from_text(&saved.property, &edited), Ok(saved));
    }

    #[test]
    fn a_damaged_file_is_an_error_at_its_line() {
        let text = sample().to_text();
        let read = |text: &str| Saved::from_text("bank::keeps_total", text).map_err(|e| e.line);
        for (from, to, line) in [
            ("failures 1", "failures 2", 1),
            ("bank::", "shop::", 2),
            ("case from", "cases from", 4),
            ("seed 7", "seed -7", 7),
            ("(1)", "(1", 8),
            ("\nat bank.rok:12", "", 6),
            ("failed assertion", "failed \\q", 5),
        ] {
            assert_eq!(read(&text.replacen(from, to, 1)), Err(line), "{from}");
        }
        assert_eq!(read(""), Err(1));
        // Cut anywhere, it is an error or has whole cases. The choices of the last can be cut short: the text of its
        // case says so when it is replayed.
        for cut in (0..text.len()).filter(|i| text.is_char_boundary(*i)) {
            if let Ok(saved) = read(&text[..cut]) {
                assert!(saved.entries.iter().zip(&sample().entries).all(|(a, b)| a.case == b.case && a.failure == b.failure), "{cut}");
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
    }
}
