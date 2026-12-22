//! Projects on a disk of the tests' own, which lists in any order, minds letter case or not, and has folders nobody can read.
//! What only a real one shows is in tests/project.rs.

#![expect(clippy::arithmetic_side_effects, reason = "small numbers of the tests' own")]

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::Component;

use super::disk::{Entry, Kind as What};
use super::*;
use crate::explain;
use crate::testgen::Rng;

/// The project's folder in the tests.
const HOME: &str = "/work/notes";

#[derive(Clone, Default)]
struct Fake {
    /// Every path there is, folders too.
    paths: BTreeMap<PathBuf, (What, Vec<u8>)>,
    ignores_case: bool,
    /// Folders that can't be listed.
    closed: BTreeSet<PathBuf>,
    order: u64,
}

impl Fake {
    fn add(&mut self, path: impl AsRef<Path>, what: What, text: &str) {
        let path = Path::new(HOME).join(path);
        for folder in path.ancestors().skip(1) {
            self.paths.entry(folder.into()).or_insert((What::Folder, Vec::new()));
        }
        self.paths.insert(path, (what, text.into()));
    }

    /// One file a line, from the project's folder, and what is in it after two spaces. As in docs/errors/.
    fn new(lines: &str) -> Fake {
        let mut fake = Fake::default();
        for line in lines.lines() {
            let (path, text) = line.split_once("  ").unwrap_or((line, ""));
            fake.add(path.trim(), What::File, text.trim());
        }
        fake
    }

    /// The path as this disk has it.
    fn stored(&self, path: &Path) -> Option<&PathBuf> {
        let lower = |p: &Path| p.to_string_lossy().to_lowercase();
        self.paths.keys().find(|p| *p == path).or_else(|| self.paths.keys().find(|p| self.ignores_case && lower(p) == lower(path)))
    }

    fn open(&self) -> Project {
        Project::open_on(self, Path::new(HOME))
    }

    fn files(&self) -> Files {
        files::list_on(self, &self.open(), 1)
    }
}

impl Disk for Fake {
    fn entries(&self, folder: &Path) -> io::Result<Vec<io::Result<Entry>>> {
        if self.closed.contains(folder) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let below = self.paths.iter().filter(|(path, _)| path.parent() == Some(folder));
        let mut entries: Vec<_> = below.map(|(p, (kind, _))| Ok(Entry { name: p.file_name().unwrap().into(), kind: *kind })).collect();
        let mut rng = Rng(self.order);
        for i in (1..entries.len()).rev() {
            entries.swap(i, rng.below(i + 1));
        }
        Ok(entries)
    }

    fn kind(&self, path: &Path) -> io::Result<Option<What>> {
        Ok(self.stored(path).map(|p| self.paths[p].0))
    }

    fn name(&self, path: &Path) -> io::Result<OsString> {
        Ok(self.stored(path).ok_or(io::ErrorKind::NotFound)?.file_name().unwrap().into())
    }

    fn read(&self, path: &Path, limit: u64) -> io::Result<Vec<u8>> {
        let text = &self.paths[self.stored(path).ok_or(io::ErrorKind::NotFound)?].1;
        Ok(text[..text.len().min(usize::try_from(limit).unwrap())].to_vec())
    }
}

/// Each problem's code, or `unread`, and its path below the project's folder.
fn found(problems: &[Problem]) -> Vec<String> {
    let below = |p: &Problem| p.at.path.strip_prefix(HOME).unwrap_or(&p.at.path).display().to_string();
    problems.iter().map(|p| format!("{} {}", p.code.unwrap_or("unread"), below(p))).collect()
}

fn read(text: &str) -> (Settings, Vec<Problem>) {
    settings::read(text, Path::new("rok.toml"))
}

fn modules(files: &Files) -> Vec<&str> {
    files.modules.iter().map(|m| m.name.as_str()).collect()
}

fn programs(files: &Files) -> Vec<(&str, &str)> {
    files.programs.iter().map(|p| (p.name.as_str(), p.file.as_str())).collect()
}

fn at(text: &str, span: Span) -> &str {
    &text[span.start as usize..span.end as usize]
}

fn fixed(text: &str, fix: &Fix) -> String {
    let mut text = text.to_string();
    for edit in fix.edits.iter().rev() {
        text.replace_range(edit.span.start as usize..edit.span.end as usize, &edit.replacement);
    }
    text
}

/// The code blocks of an error's page, and their language.
fn examples(text: &str) -> Vec<(&str, &str)> {
    text.split("\n```").skip(1).step_by(2).filter_map(|b| b.split_once('\n')).collect()
}

#[test]
fn a_wrong_example_has_its_error_and_no_other_and_a_right_one_has_none() {
    let mut pages = 0;
    for page in explain::all().filter(|e| e.code.starts_with("R11")) {
        pages += 1;
        for (n, (language, text)) in examples(page.text).into_iter().enumerate() {
            let problems = match language {
                "toml" => read(text).1,
                "text" => {
                    let fake = Fake::new(text);
                    [fake.open().problems, fake.files().problems].concat()
                }
                other => panic!("{}: {other}", page.code),
            };
            let mut codes: Vec<_> = problems.iter().map(|p| p.code).collect();
            codes.dedup();
            assert_eq!(codes, [Some(page.code)][n..], "{}: {problems:?}", page.code);
        }
        assert_eq!(examples(page.text).len(), 2, "{}", page.code);
    }
    assert_eq!(pages, Code::ALL.len());
}

#[test]
fn every_key_is_read_with_its_place() {
    let text = "\u{FEFF}# A comment, with \"quotes\" and é.\r\nname = \"notes\"  # here\r\n\tversion=\"0.10.0\"\r\n\r\noptimize = [ # one a line\n  \"net.codec\",\n\n  \"text\" ,\n]\nnative = []";
    let (settings, problems) = read(text);
    assert_eq!(problems, []);
    let (name, version) = (settings.name.unwrap(), settings.version.unwrap());
    assert_eq!((at(text, name.key), at(text, name.span), name.text.as_str()), ("name", "notes", "notes"));
    assert_eq!((at(text, version.key), at(text, version.span)), ("version", "0.10.0"));
    let optimize = settings.optimize.unwrap();
    assert_eq!(at(text, optimize.key), "optimize");
    assert_eq!(
        optimize.entries.iter().map(|(t, s)| (t.as_str(), at(text, *s))).collect::<Vec<_>>(),
        [("net.codec", "net.codec"), ("text", "text")]
    );
    assert_eq!(settings.native.map(|n| n.entries), Some(vec![]));
}

#[test]
fn a_file_may_say_nothing() {
    for text in ["", "\n", "# nothing", "\u{FEFF}", " \t\r\n"] {
        assert_eq!(read(text), (Settings::default(), vec![]), "{text:?}");
    }
}

/// A wrong text, its errors with the part they are at, and the text that the first fix makes.
type Case<'a> = (&'a str, &'a [(&'a str, &'a str)], Option<&'a str>);

#[test]
fn a_mistake_is_one_error_at_its_place() {
    let long = format!("name = \"{}\"", "a".repeat(101));
    let cases: &[Case] = &[
        // How it is written.
        ("name", &[("R1101", "")], None),
        ("name: \"a\"", &[("R1101", ":")], None),
        ("name =", &[("R1101", "name")], None),
        ("name = # none", &[("R1101", "name")], None),
        ("= \"a\"", &[("R1101", "=")], None),
        ("\"name\" = \"a\"", &[("R1101", "\"")], None),
        ("a.b = \"a\"", &[("R1101", ".")], None),
        ("name = \"a", &[("R1101", "\"a")], None),
        ("name = \"a\nversion = \"1\"", &[("R1101", "\"a"), ("R1104", "1")], None),
        ("name = \"a\\\"b\"", &[("R1101", "\\")], None),
        ("name = \"a\\", &[("R1101", "\"a\\")], None),
        ("name = \"\"\"\na\"\"\"\nversion = 1", &[("R1101", "\"\"\""), ("R1104", "1")], None),
        ("name = 'a'", &[("R1101", "'a'")], Some("name = \"a\"")),
        ("name = 'a", &[("R1101", "'a")], None),
        ("name = '''a'''", &[("R1101", "'''")], None),
        ("name = \"a\" version = \"0.1.0\"", &[("R1101", "version = \"0.1.0\"")], None),
        ("name = \"a\u{202E}\"", &[("R1101", "\u{202E}")], None),
        ("# a\u{202E}b\rc\nname = \"a\"", &[("R1101", "\u{202E}")], None),
        ("name = \"a\"\r", &[("R1101", "\r")], None),
        ("\0", &[("R1101", "\0")], None),
        ("name = a\0", &[("R1101", "\0")], None),
        // Lists.
        ("optimize = [\"a\" \"b\"]", &[("R1101", "")], Some("optimize = [\"a\", \"b\"]")),
        ("optimize = [,]", &[("R1101", ",")], None),
        ("optimize = [\"a\",,\"b\"]", &[("R1101", ",")], None),
        ("optimize = [\"a\"", &[("R1101", "[")], None),
        ("optimize = [\"a\",\n\nversion = 1", &[("R1101", "["), ("R1104", "1")], None),
        ("optimize = [[\"a\"], \"b\"]", &[("R1101", "[")], None),
        ("optimize = [\"a]\n", &[("R1101", "["), ("R1101", "\"a]")], None),
        // Keys.
        ("names = \"a\"", &[("R1102", "names")], Some("name = \"a\"")),
        ("NAME = \"a\"", &[("R1102", "NAME")], Some("name = \"a\"")),
        ("names = \"a\"\nname = \"b\"", &[("R1102", "names")], None),
        ("license = \"a\"", &[("R1102", "license")], None),
        ("[package]\nname = 1", &[("R1102", "[package]")], None),
        ("[[bin]]\nname = 'a'", &[("R1102", "[[bin]"), ("R1101", "'a'")], None),
        ("[", &[("R1102", "[")], None),
        ("name = \"a\"\nname = \"a\"", &[("R1103", "name")], None),
        ("native = [\"a\", \"b\", \"a\"]", &[("R1103", "a")], None),
        // Values.
        ("name = notes", &[("R1104", "notes")], Some("name = \"notes\"")),
        ("name = 5 # five", &[("R1104", "5")], None),
        ("name = [\"a\"]", &[("R1104", "[\"a\"]")], None),
        ("name = \"\"", &[("R1104", "")], None),
        ("name = \"_\"", &[("R1104", "_")], None),
        ("name = \"fn\"", &[("R1104", "fn")], None),
        ("name = \"std\"", &[("R1104", "std")], None),
        ("name = \"-my-tool\"", &[("R1104", "-my-tool")], Some("name = \"my-tool\"")),
        ("name = \"my-tool-\"", &[("R1104", "my-tool-")], Some("name = \"my-tool\"")),
        ("name = \"my--tool\"", &[("R1104", "my--tool")], Some("name = \"my-tool\"")),
        ("name = \"-\"", &[("R1104", "-")], None),
        ("name = \"2-a\"", &[("R1104", "2-a")], None),
        ("name = \"a-é\"", &[("R1104", "a-é")], None),
        ("name = \"a.b-c\"", &[("R1104", "a.b-c")], None),
        ("name = my-tool", &[("R1104", "my-tool")], Some("name = \"my-tool\"")),
        ("name = \"é\"", &[("R1104", "é")], None),
        ("name = \"a \"", &[("R1104", "a ")], None),
        (&long, &[("R1104", &long[8..109])], None),
        ("version = 0.1.0", &[("R1104", "0.1.0")], Some("version = \"0.1.0\"")),
        ("version = \"1.0\"", &[("R1104", "1.0")], None),
        ("version = \"1.0.0-rc\"", &[("R1104", "1.0.0-rc")], None),
        ("version = \"1.02.0\"", &[("R1104", "1.02.0")], None),
        ("version = \"1..0\"", &[("R1104", "1..0")], None),
        ("version = \"1.0.+1\"", &[("R1104", "1.0.+1")], None),
        ("version = \"1.0.4294967296\"", &[("R1104", "1.0.4294967296")], None),
        ("optimize = \"net.codec\"", &[("R1104", "\"net.codec\"")], Some("optimize = [\"net.codec\"]")),
        ("optimize = net.codec", &[("R1104", "net.codec")], Some("optimize = [\"net.codec\"]")),
        ("optimize = [net]", &[("R1104", "net")], Some("optimize = [\"net\"]")),
        ("optimize = [\"src/net/codec/\"]", &[("R1104", "src/net/codec/")], Some("optimize = [\"net.codec\"]")),
        ("optimize = [\"net.\"]", &[("R1104", "net.")], None),
        ("optimize = [\"bin\", \"std.text\"]", &[("R1104", "bin"), ("R1104", "std.text")], None),
        ("name = \"a\"\nnative = [\"b\", \"a\"]", &[("R1104", "a")], None),
        ("name = \"my-a\"\nnative = [\"my_a\"]", &[("R1104", "my_a")], None),
        ("native = [\"my-json\", \"json\", \"my_json\"]", &[("R1103", "my_json")], None),
        ("native = [\"my_json\", \"my-json\"]", &[("R1103", "my-json")], None),
        ("native = [\"-json\"]", &[("R1104", "-json")], Some("native = [\"json\"]")),
        ("optimize = [\"my-tool\"]", &[("R1104", "my-tool")], None),
    ];
    for (text, want, fix) in cases {
        let (_, problems) = read(text);
        let got: Vec<_> = problems.iter().map(|p| (p.code.unwrap(), at(text, p.at.span.unwrap()))).collect();
        assert_eq!(got, *want, "{text:?}: {problems:?}");
        let made = problems[0].fix.as_ref().map(|f| fixed(text, f));
        assert_eq!(made.as_deref(), *fix, "{text:?}");
        if let Some(made) = made {
            assert_eq!(read(&made).1, [], "{made:?}");
        }
    }
}

#[test]
fn a_repeated_key_keeps_its_first_value_and_names_its_place() {
    let text = "name = \"a\"\nname = \"b\"";
    let (settings, problems) = read(text);
    assert_eq!(settings.name.unwrap().text, "a");
    assert_eq!(problems[0].at.span, Some(Span { start: 11, end: 15 }));
    assert_eq!(problems[0].related[0].0.span, Some(Span { start: 0, end: 4 }));
}

/// Text that is nearly a `rok.toml`, or one with a few characters gone, doubled or put in.
fn random_toml(rng: &mut Rng) -> String {
    const PIECES: &[&str] = &[
        "name",
        "version",
        "optimize",
        "native",
        "names",
        " = ",
        "=",
        "\"notes\"",
        "\"my-tool\"",
        "\"my_tool\"",
        "\"0.1.0\"",
        "\"net.codec\"",
        "[",
        "]",
        ",",
        "\n",
        "\n",
        "\r\n",
        "\r",
        " ",
        "\t",
        "# c",
        "'a'",
        "'",
        "\"",
        "\"\"\"",
        "\\",
        "é",
        "\u{202E}",
        "\0",
        "\u{FEFF}",
        "0.1.0",
        ".",
        "[package]",
        "-",
    ];
    const RIGHT: &str =
        "# c\nname = \"notes\"\r\nversion = \"0.1.0\"\noptimize = [\"net.codec\", \"é\", # d\n \"b\"]\nnative = ['json', x]\n";
    if rng.chance(50) {
        return (0..rng.below(25)).map(|_| rng.pick(PIECES)).collect();
    }
    let mut chars: Vec<char> = RIGHT.chars().collect();
    for _ in 0..rng.below(4) {
        let i = rng.below(chars.len());
        match rng.below(3) {
            0 => _ = chars.remove(i),
            1 => chars.insert(i, chars[i]),
            _ => chars.insert(i, rng.pick(PIECES).chars().next().unwrap()),
        }
    }
    chars.into_iter().collect()
}

#[test]
fn any_text_is_read_and_every_place_is_in_it() {
    let (mut right, mut mended) = (0, 0);
    for seed in 0..20_000 {
        let text = random_toml(&mut Rng(seed));
        let (settings, problems) = read(&text);
        right += usize::from(problems.is_empty());
        // `at` panics if a place is outside the text or cuts a character.
        let mut starts = Vec::new();
        for p in &problems {
            starts.push(p.at.span.unwrap().start);
            let _ = at(&text, p.at.span.unwrap());
            if let Some(fix) = p.fix.as_ref().filter(|f| f.safe) {
                // A safe fix takes its error away, and brings none that wasn't hidden behind it.
                let after = read(&fixed(&text, fix)).1;
                assert!(after.len() <= problems.len(), "{text:?}: {problems:?}, then {after:?}");
                mended += 1;
            }
        }
        assert!(starts.is_sorted(), "{text:?}");
        for text_of in settings.name.iter().chain(&settings.version) {
            assert_eq!(at(&text, text_of.span), text_of.text);
        }
        for (entry, span) in settings.optimize.iter().chain(&settings.native).flat_map(|l| &l.entries) {
            assert_eq!(at(&text, *span), entry);
        }
    }
    assert!(right > 100 && mended > 100, "{right} without an error, {mended} fixes");
}

#[test]
fn the_example_in_the_design() {
    let fake = Fake::new(
        "rok.toml  name = \"notes\"\nsrc/main.rok\nsrc/text.rok\nsrc/net/http/parse.rok\nsrc/net/http/get.rok\nsrc/bin/import.rok\nsrc/bin/my-tool.rok",
    );
    let files = fake.files();
    assert_eq!(files.problems, []);
    assert!(files.complete);
    assert_eq!(
        files.modules,
        [
            Module { name: String::new(), files: vec!["src/main.rok".into(), "src/text.rok".into()] },
            Module { name: "net.http".into(), files: vec!["src/net/http/get.rok".into(), "src/net/http/parse.rok".into()] },
        ]
    );
    assert_eq!(programs(&files), [("notes", "src/main.rok"), ("import", "src/bin/import.rok"), ("my-tool", "src/bin/my-tool.rok")]);
    let all: Vec<_> = files.all().collect();
    assert_eq!(
        all,
        ["src/main.rok", "src/text.rok", "src/net/http/get.rok", "src/net/http/parse.rok", "src/bin/import.rok", "src/bin/my-tool.rok"]
    );
}

/// Its program, which is a file, has the `-`; a `use` can't.
#[test]
fn a_name_with_a_dash() {
    let fake = Fake::new("rok.toml  name = \"my-tool\"\nsrc/main.rok\nsrc/my_tool/a.rok\nsrc/bin/my_tool.rok");
    let (project, files) = (fake.open(), fake.files());
    assert_eq!((project.name(), word("my-tool-2").as_str()), (Some("my-tool"), "my_tool_2"));
    assert_eq!((project.problems.len(), files.problems.len()), (0, 0));
    // Two files, on every disk.
    assert_eq!(programs(&files), [("my-tool", "src/main.rok"), ("my_tool", "src/bin/my_tool.rok")]);
    let fake = Fake::new("rok.toml  name = \"my-tool\"\nsrc/main.rok\nsrc/bin/My-Tool.rok\nsrc/my-tool/a.rok");
    assert_eq!(found(&fake.files().problems), ["R1108 src/bin/My-Tool.rok", "R1106 src/my-tool"]);
}

/// Each project's files and its problems.
#[test]
fn odd_folders() {
    let cases: &[(&str, &[&str], &[&str])] = &[
        // Both are programs: `notes`, after the folder, and `main`.
        ("rok.toml\nsrc/main.rok\nsrc/bin/main.rok", &["src/main.rok", "src/bin/main.rok"], &[]),
        // `Main.rok` is a file like any other, on every disk.
        ("rok.toml\nsrc/Main.rok", &["src/Main.rok"], &[]),
        ("rok.toml\nsrc/main.rok\nsrc/bin/Notes.rok", &["src/main.rok", "src/bin/Notes.rok"], &["R1108 src/bin/Notes.rok"]),
        // Without src/main.rok there is no program of that name.
        ("rok.toml\nsrc/a.rok\nsrc/bin/notes.rok", &["src/a.rok", "src/bin/notes.rok"], &[]),
        ("rok.toml\nsrc/bin/a.rok\nsrc/bin/A.rok", &["src/bin/A.rok", "src/bin/a.rok"], &["R1107 src/bin/a.rok"]),
        ("rok.toml\nsrc/bin/x/y/a.rok\nsrc/bin/data/a.txt", &[], &["R1109 src/bin/x"]),
        // Only at the top is `bin` special.
        ("rok.toml\nsrc/net/bin/a.rok", &["src/net/bin/a.rok"], &[]),
        // Hidden, and `build` beside `src` and in it.
        ("rok.toml\nsrc/.git2/a.rok\nsrc/.a.rok\nsrc/._b.rok\nbuild/a.rok\nsrc/build/a.rok", &["src/build/a.rok"], &[]),
        // One error for a folder, however much is in it, and none without code.
        ("rok.toml\nsrc/a-b/a.rok\nsrc/a-b/c/d.rok\nsrc/a-b/c/e-f/g.rok\nsrc/1/a.txt", &[], &["R1106 src/a-b"]),
        ("rok.toml\nsrc/a/while/b/c.rok\nsrc/std/a.rok\nsrc/a/std/a.rok", &["src/a/std/a.rok"], &["R1106 src/a/while", "R1106 src/std"]),
        // Folders alike matter only with code.
        ("rok.toml\nsrc/a/a.rok\nsrc/A/x.txt\nsrc/b/x.txt\nsrc/B/x.txt", &["src/a/a.rok"], &["R1107 src/a"]),
        ("rok.toml\nsrc/bin/a.rok\nsrc/Bin/x.txt", &["src/bin/a.rok"], &["R1107 src/bin"]),
        // Other projects and repositories.
        ("rok.toml\nsrc/a.rok\nsrc/x/rok.toml\nsrc/x/src/a.rok\nsrc/y/.git/HEAD\nsrc/y/a.rok", &["src/a.rok"], &[]),
        ("rok.toml\nsrc/a.rok\nsrc/x/ROK.toml\nsrc/x/a.rok", &["src/a.rok"], &["R1107 src/x/ROK.toml"]),
        ("rok.toml  optimize = [\"a\"]\nsrc/rok.toml\nsrc/a/a.rok", &[], &["R1110 src"]),
        // No code at all is no error here: whoever wanted some says so.
        ("rok.toml\nsrc/a.txt", &[], &[]),
        ("rok.toml  optimize = [\"a\"]", &[], &["R1110 src"]),
        ("rok.toml\nsrc", &[], &["R1110 src"]),
        ("rok.toml\nsrc/a.ROK\nsrc/.rok\nsrc/b.rok/c.txt", &[], &[]),
        // `optimize`: a folder, or one above others with code.
        ("rok.toml  optimize = [\"a.b\", \"a\", \"a.b.c\"]\nsrc/a/b/c/x.rok\nsrc/ab/x.txt", &["src/a/b/c/x.rok"], &[]),
        ("rok.toml  optimize = [\"ab\"]\nsrc/abc/x.rok\nsrc/ab/x.txt", &["src/abc/x.rok"], &["R1105 rok.toml"]),
    ];
    for (tree, want, problems) in cases {
        let fake = Fake::new(tree);
        let files = fake.files();
        assert_eq!(fake.open().problems, [], "{tree}");
        assert_eq!(
            (files.all().collect::<Vec<_>>().as_slice(), found(&files.problems).as_slice()),
            (*want, &*problems.iter().map(ToString::to_string).collect::<Vec<_>>()),
            "{tree}"
        );
    }
}

#[test]
fn what_is_left_out_is_named() {
    let mut fake = Fake::new("rok.toml\nsrc/a.rok\nsrc/x/rok.toml\nsrc/y/.git");
    for link in ["src/link.rok", "src/folder", "src/notes.txt"] {
        fake.add(link, What::Link, "");
    }
    fake.add("src/pipe.rok", What::Other, "");
    let separate: Vec<_> =
        fake.files().separate.into_iter().map(|s| (s.path.strip_prefix(HOME).unwrap().display().to_string(), s.why)).collect();
    let want = [("src/folder", Why::Link), ("src/link.rok", Why::Link), ("src/x", Why::Project), ("src/y", Why::Repository)];
    assert_eq!(separate, want.map(|(path, why)| (path.to_string(), why)));
}

#[test]
fn a_near_folder_is_suggested() {
    let fake = Fake::new("rok.toml  optimize = [\"net.codecs\", \"nets\", \"x\"]\nsrc/net/codec/a.rok");
    let problems = fake.files().problems;
    let fixes: Vec<_> = problems.iter().map(|p| p.fix.as_ref().map(|f| (f.safe, f.edits[0].replacement.as_str()))).collect();
    assert_eq!(fixes, [Some((false, "net.codec")), Some((false, "net")), None]);
}

/// Without a `name`, two worktrees of one project can differ in whether its programs clash, so the error says where the name is from.
#[test]
fn a_program_is_named_by_the_project_or_its_folder() {
    let named = Fake::new("rok.toml  name = \"tool\"\nsrc/main.rok");
    assert_eq!(programs(&named.files()), [("tool", "src/main.rok")]);
    let unnamed = Fake::new("rok.toml\nsrc/main.rok\nsrc/bin/notes.rok").files();
    assert_eq!(programs(&unnamed), [("notes", "src/main.rok"), ("notes", "src/bin/notes.rok")]);
    assert!(unnamed.problems[0].message.contains("its folder"), "{:?}", unnamed.problems);
    // The root of a disk has no name.
    let mut root = Fake::default();
    root.add("/rok.toml", What::File, "");
    root.add("/src/main.rok", What::File, "");
    let project = Project::open_on(&root, Path::new("/"));
    let files = files::list_on(&root, &project, 1);
    assert_eq!((project.name(), found(&files.problems)), (None, vec!["unread /rok.toml".to_string()]));
    assert!(files.complete, "nothing was unreadable");
}

#[test]
fn what_cannot_be_read_is_said_and_the_rest_is_listed() {
    let mut fake = Fake::new("rok.toml  optimize = [\"b\"]\nsrc/a.rok\nsrc/b/a.rok\nsrc/c/a.rok");
    fake.closed.insert(Path::new(HOME).join("src/b"));
    let files = fake.files();
    assert_eq!(files.all().collect::<Vec<_>>(), ["src/a.rok", "src/c/a.rok"]);
    // `b` may have code: nobody knows.
    assert_eq!(found(&files.problems), ["unread src/b"]);
    assert!(!files.complete);
}

#[cfg(unix)]
#[test]
fn a_name_that_is_not_utf8() {
    use std::os::unix::ffi::OsStringExt as _;
    let name = |bytes: &[u8]| Path::new("src").join(OsString::from_vec(bytes.to_vec()));
    let mut fake = Fake::new("rok.toml\nsrc/a.rok");
    fake.add(name(b"\xFF.rok"), What::File, "");
    fake.add(name(b"\xFE.txt"), What::File, "");
    fake.add(name(b"\xFD").join("b.rok"), What::File, "");
    fake.add(name(b"\xFC").join("b.txt"), What::File, "");
    let files = fake.files();
    assert_eq!(files.all().collect::<Vec<_>>(), ["src/a.rok"]);
    let codes: Vec<_> = files.problems.iter().map(|p| p.code).collect();
    assert_eq!(codes, [Some("R1106"), None]);
}

#[test]
fn a_rok_toml_that_is_no_small_file_of_that_name() {
    let marker = Path::new(HOME).join(PROJECT_FILE);
    for (kind, said) in [(What::Folder, "a folder"), (What::Link, "a symbolic link"), (What::Other, "something else")] {
        let mut fake = Fake::default();
        fake.add("rok.toml", kind, "");
        assert_eq!(find_on(&fake, Path::new(HOME)).unwrap().as_deref(), Some(Path::new(HOME)), "{said}");
        let project = fake.open();
        assert_eq!(found(&project.problems), ["unread rok.toml"]);
        assert!(project.problems[0].message.ends_with(said), "{:?}", project.problems);
    }
    for (size, problems) in [(LARGEST, 0), (LARGEST + 1, 1)] {
        let mut fake = Fake::default();
        fake.add("rok.toml", What::File, &"#".repeat(usize::try_from(size).unwrap()));
        assert_eq!(fake.open().problems.len(), problems, "{size}");
    }
    let mut fake = Fake::default();
    fake.add("rok.toml", What::File, "");
    fake.paths.insert(marker, (What::File, b"name = \"a\"\n# \xFF".to_vec()));
    let project = fake.open();
    assert_eq!((found(&project.problems), project.text.as_str()), (vec!["R0001 rok.toml".into()], "name = \"a\"\n# "));
    assert_eq!(project.settings, Settings::default());
}

/// A disk that ignores letter case finds `Rok.toml` and `Src` under the right names; others don't.
#[test]
fn letter_case_is_the_same_on_every_disk() {
    let mut fake = Fake::new("Rok.toml\nSrc/a.rok");
    assert_eq!(find_on(&fake, Path::new(HOME)), Ok(None));
    fake.ignores_case = true;
    assert_eq!(find_on(&fake, Path::new(HOME)), Ok(Some(HOME.into())));
    assert_eq!(found(&fake.open().problems), ["R1107 Rok.toml"]);
    assert_eq!(found(&fake.files().problems), ["R1107 Src"]);
    fake.ignores_case = false;
    assert_eq!(found(&fake.files().problems), ["R1110 src"]);
}

#[test]
fn going_up_stops_at_a_repository() {
    let mut fake = Fake::new("rok.toml\n.git/HEAD\nsrc/a/b.rok\nsrc/x/.git  gitdir: elsewhere\nsrc/x/y/a.rok");
    let from = |fake: &Fake, path: &str| find_on(fake, &Path::new(HOME).join(path)).unwrap();
    assert_eq!(from(&fake, "src/a").as_deref(), Some(Path::new(HOME)));
    assert_eq!(from(&fake, ""), Some(HOME.into()), "`.git` beside it doesn't hide it");
    assert_eq!(from(&fake, "src/x/y"), None);
    fake.add("src/x/rok.toml", What::File, "");
    assert_eq!(from(&fake, "src/x/y"), Some(Path::new(HOME).join("src/x")));
}

const NAMES: &[&str] = &["a", "b", "A", "net", "bin", "src", "std", "x-y", "fn", ".h", "main", "work"];

/// A project with folders, files, links, and other projects and repositories in it.
fn random_tree(rng: &mut Rng) -> Fake {
    let mut fake = Fake::default();
    fake.add("rok.toml", What::File, rng.pick(&["", "name = \"a\"", "optimize = [\"a\", \"net.b\"]"]));
    for _ in 0..rng.below(40) {
        let depth = rng.below(4);
        let mut path = PathBuf::from("src");
        path.extend((0..depth).map(|_| rng.pick(NAMES)));
        let name = rng.pick(NAMES);
        match rng.below(20) {
            0 => fake.add(path.join("rok.toml"), What::File, ""),
            1 => fake.add(path.join(".git"), What::File, ""),
            2 => fake.add(path.join(format!("{name}_link.rok")), What::Link, ""),
            3 => fake.add(path.join(format!("{name}.txt")), What::File, ""),
            4 if depth > 0 => _ = fake.closed.insert(Path::new(HOME).join(path)),
            _ => fake.add(path.join(format!("{name}.rok")), What::File, ""),
        }
    }
    fake.order = rng.next();
    fake
}

/// Whether a rok file belongs to the project at `root`, written once more from the rules, a path at a time.
fn belongs(fake: &Fake, root: &Path, file: &Path) -> bool {
    let Ok(below) = file.strip_prefix(root.join("src")) else { return false };
    let folders: Vec<_> = below
        .parent()
        .unwrap()
        .components()
        .map(|c| match c {
            Component::Normal(name) => name.to_str().unwrap(),
            other => panic!("{other:?}"),
        })
        .collect();
    let mut reached = file.ancestors().skip(1).take_while(|f| *f != root);
    let own = !reached.any(|f| fake.closed.contains(f) || [".git", PROJECT_FILE].iter().any(|n| fake.paths.contains_key(&f.join(n))));
    let named = match folders[..] {
        ["bin"] => true,
        ["bin" | "std", ..] => false,
        _ => !folders.iter().any(|f| ["x-y", "fn", ".h"].contains(f)),
    };
    own && named && !below.file_name().unwrap().to_str().unwrap().starts_with('.')
}

#[test]
fn the_files_of_any_tree() {
    let (mut listed, mut nested) = (0, 0);
    for seed in 0..3000 {
        let mut fake = random_tree(&mut Rng(seed));
        let files = fake.files();
        // The same whatever the order of the disk, and the number of threads.
        fake.order ^= 1;
        assert_eq!(files::list_on(&fake, &fake.open(), 4), files, "{seed}");
        // Every folder with a rok.toml is a project, and no file is in two of them.
        let roots: Vec<_> = fake.paths.keys().filter(|p| p.ends_with(PROJECT_FILE)).map(|p| p.parent().unwrap().to_path_buf()).collect();
        nested += roots.len() - 1;
        let mut owner: BTreeMap<PathBuf, &Path> = BTreeMap::new();
        for root in &roots {
            let project = Project::open_on(&fake, root);
            let files = files::list_on(&fake, &project, 1);
            for file in files.all() {
                let file = root.join(file);
                assert_eq!(owner.insert(file.clone(), root), None, "{seed}: {} twice", file.display());
                assert_eq!(find_on(&fake, file.parent().unwrap()), Ok(Some(root.clone())), "{seed}: {}", file.display());
                listed += 1;
            }
            for (file, _) in fake.paths.iter().filter(|(p, (k, _))| *k == What::File && p.extension().is_some_and(|e| e == "rok")) {
                let is_in = owner.get(file) == Some(&root.as_path());
                assert_eq!(is_in, belongs(&fake, root, file), "{seed}: {} in {}", file.display(), root.display());
            }
            for s in &files.separate {
                assert!(s.path.starts_with(root), "{seed}");
            }
        }
    }
    assert!(listed > 5000 && nested > 1000, "{listed} files, {nested} projects in others");
}

#[test]
fn threads_change_nothing() {
    let mut fake = Fake::new("rok.toml");
    for n in 0..300 {
        fake.add(format!("src/m{n}/{}/a.rok", n % 7), What::File, "");
        fake.add(format!("src/m{n}/a.rok"), What::File, "");
    }
    let one = fake.files();
    assert_eq!((modules(&one).len(), one.problems.len()), (300, 300));
    for threads in [2, 4, 64] {
        assert_eq!(files::list_on(&fake, &fake.open(), threads), one);
    }
}
