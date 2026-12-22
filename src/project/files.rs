//! Which files belong to a project: the folders in `src/`, each a module, and the programs.
//!
//! What a folder says is decided by its own entries and by its place, never by the order in which the disk lists them.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::code::Code;
use super::disk::{Disk, Entry, Kind, misnamed};
use super::settings::List;
use super::{PROJECT_FILE, Place, Problem, Project, is_name, not_a_name};
use crate::check::closest;

/// A folder with rok files directly in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Module {
    /// As a `use` writes it: `net.http`. Empty for the files directly in `src/`.
    pub name: String,
    /// From the project's folder, with `/`: `src/net/http/get.rok`. By name.
    pub files: Vec<String>,
}

/// What `rok build` makes one executable of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    pub name: String,
    /// `src/main.rok`, which stands for the module with no name, or a file in `src/bin/`, a module alone.
    pub file: String,
}

/// Something below `src/` that isn't part of the project though it may look so.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Separate {
    pub path: PathBuf,
    pub why: Why,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Why {
    /// A folder with its own `rok.toml`: another project.
    Project,
    /// A folder with `.git`: another repository, where [`find`](super::find) wouldn't get up to this project either.
    Repository,
    /// A symlink with the name of a rok file, or one that a folder with code can have. `src/my-tool` is not listed.
    Link,
}

/// What belongs to a project.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Files {
    /// By name. Without `src/bin/`.
    pub modules: Vec<Module>,
    /// The one of `src/main.rok` first, if there is one, and those in `src/bin/` by name.
    pub programs: Vec<Program>,
    /// By path.
    pub separate: Vec<Separate>,
    /// By path.
    pub problems: Vec<Problem>,
    /// Whether everything could be read. Otherwise there may be more files.
    pub complete: bool,
}

impl Files {
    /// Every file, each once: those of the modules, then those in `src/bin/`.
    pub fn all(&self) -> impl Iterator<Item = &str> {
        let bin = self.programs.iter().map(|p| p.file.as_str()).filter(|f| *f != MAIN);
        self.modules.iter().flat_map(|m| m.files.iter().map(String::as_str)).chain(bin)
    }

    /// Whether there is code in a folder or below it.
    fn has_code(&self, module: &str) -> bool {
        // `.` is before every character of a name, so what is below `net` follows it, before `net2`.
        let at = self.modules.partition_point(|m| m.name.as_str() < module);
        self.modules.get(at).and_then(|m| m.name.strip_prefix(module)).is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
    }
}

const SOURCE: &str = "src";
const BIN: &str = "bin";
const MAIN: &str = "src/main.rok";

/// How many folders a thread is started for: with fewer it takes longer to start than it saves.
const FOLDERS_FOR_A_THREAD: usize = 32;

/// How many missing folders get a "did you mean": each is compared with every folder there is.
const HINTS: usize = 20;

/// Eight were hardly faster than four (bench/README.md).
const THREADS: usize = 4;

/// What a folder is.
#[derive(Clone)]
enum Role {
    Module(String),
    Bin,
    /// It can't have code in it, nor can what is below it: an index into `Walk::bad`.
    Bad(usize),
}

struct Task {
    folder: PathBuf,
    role: Role,
}

/// What a folder's own entries say. The files are by name, and the rest is sorted at the end.
#[derive(Default)]
struct Listed {
    separate: Option<Why>,
    /// The names of its rok files.
    files: Vec<String>,
    folders: Vec<std::ffi::OsString>,
    links: Vec<PathBuf>,
    problems: Vec<Problem>,
}

#[derive(Default)]
struct Walk {
    files: Files,
    /// Folders that can't have code, with the error if one has.
    bad: Vec<(Problem, bool)>,
    /// Two folders whose names differ in letter case only, as modules, and the error if one has code.
    alike: Vec<([String; 2], Problem)>,
}

pub(super) fn list(disk: &impl Disk, project: &Project) -> Files {
    let threads = std::thread::available_parallelism().map_or(1, usize::from).min(THREADS);
    list_on(disk, project, threads)
}

pub(super) fn list_on(disk: &impl Disk, project: &Project, threads: usize) -> Files {
    let source = project.folder.join(SOURCE);
    let mut walk = Walk::default();
    let walked = has_source(disk, &source).and_then(|()| walk.folders(disk, &source, threads));
    let has_source = walked.is_ok();
    walk.files.problems.extend(walked.err());
    let Walk { mut files, bad, alike } = walk;
    files.modules.sort_by(|a, b| a.name.cmp(&b.name));
    files.programs.sort_by(|a, b| a.name.cmp(&b.name));
    files.separate.sort();
    files.problems.extend(bad.into_iter().filter(|b| b.1).map(|b| b.0));
    let has_code = |name: &String| files.has_code(name) || (name == BIN && !files.programs.is_empty());
    let alike: Vec<_> = alike.into_iter().filter(|(names, _)| names.iter().any(has_code)).map(|a| a.1).collect();
    files.problems.extend(alike);
    files.complete = files.problems.iter().all(|p| p.code.is_some());
    // One mistake is one error.
    if let Some(optimize) = &project.settings.optimize
        && files.complete
        && has_source
    {
        check_folders(optimize, project, &mut files);
    }
    add_main(project, &mut files);
    files.problems.sort_by(|a, b| {
        let start = |p: &Problem| p.at.span.map(|s| s.start);
        (&a.at.path, start(a), a.code, &a.message).cmp(&(&b.at.path, start(b), b.code, &b.message))
    });
    files
}

/// Whether the project has its `src`, under this very name.
fn has_source(disk: &impl Disk, source: &Path) -> Result<(), Problem> {
    let failed = |e: io::Error| Problem::unread(source, e.to_string());
    let wrong = |what: &str| Err(Problem::new(Code::NoSource, source, what));
    match disk.kind(source).map_err(failed)? {
        Some(Kind::Folder) => {}
        Some(Kind::Link) => return wrong("`src` is a symbolic link, and those are no part of a project"),
        Some(_) => return wrong("`src` has to be a folder"),
        None => return wrong("the project has no folder `src`, where its code goes"),
    }
    let name = disk.name(source).map_err(failed)?;
    if name == SOURCE { Ok(()) } else { Err(misnamed(&source.with_file_name(&name), SOURCE)) }
}

impl Walk {
    /// Lists `source` and the folders below it, a level at a time.
    fn folders(&mut self, disk: &impl Disk, source: &Path, threads: usize) -> Result<(), Problem> {
        let mut level = vec![Task { folder: source.to_path_buf(), role: Role::Module(String::new()) }];
        while !level.is_empty() {
            let listed = on_threads(threads, &level, |task| Listed::of(disk, &task.folder));
            let mut next = Vec::new();
            for (task, listed) in level.iter().zip(listed) {
                self.take(task, listed, &mut next);
            }
            level = next;
        }
        if self.files.separate.iter().any(|s| s.path == source) {
            let message = "`src` is no part of this project: it has a `rok.toml` or a `.git` of its own";
            return Err(Problem::new(Code::NoSource, source, message));
        }
        Ok(())
    }

    /// Takes in what a folder holds, and adds the folders in it to `next`.
    fn take(&mut self, task: &Task, listed: Listed, next: &mut Vec<Task>) {
        self.files.problems.extend(listed.problems);
        if let Some(why) = listed.separate {
            self.files.separate.push(Separate { path: task.folder.clone(), why });
            return;
        }
        self.files.separate.extend(listed.links.into_iter().map(|path| Separate { path, why: Why::Link }));
        if !listed.files.is_empty() {
            self.code(task, listed.files);
        }
        let mut names = Vec::new();
        for name in listed.folders {
            let folder = task.folder.join(&name);
            let role = match &task.role {
                Role::Bad(i) => Role::Bad(*i),
                Role::Bin => self.bad(Code::FolderInBin, &folder, "`src/bin` has no folders: each file in it is a program".into()),
                Role::Module(parent) => match name.to_str() {
                    Some(BIN) if parent.is_empty() => {
                        names.push(BIN.to_string());
                        Role::Bin
                    }
                    Some("std") if parent.is_empty() => self.bad(Code::FolderName, &folder, "`std` is the standard library".into()),
                    Some(name) if is_name(name) => {
                        names.push(name.to_string());
                        Role::Module(if parent.is_empty() { name.into() } else { format!("{parent}.{name}") })
                    }
                    Some(name) => {
                        self.bad(Code::FolderName, &folder, format!("`use` can't name the folder `{name}`: {}", not_a_name(name)))
                    }
                    None => self.bad(Code::FolderName, &folder, "`use` can't name this folder: its name isn't UTF-8".into()),
                },
            };
            next.push(Task { folder, role });
        }
        if let Role::Module(parent) = &task.role {
            let module = |name: &str| if parent.is_empty() { name.into() } else { format!("{parent}.{name}") };
            for [a, b] in alike(names) {
                let problem = same_but_for_case(&task.folder, &a, &b);
                self.alike.push(([module(&a), module(&b)], problem));
            }
        }
    }

    fn bad(&mut self, code: Code, folder: &Path, message: String) -> Role {
        self.bad.push((Problem::new(code, folder, message), false));
        Role::Bad(self.bad.len().saturating_sub(1))
    }

    /// Takes in the rok files directly in a folder.
    fn code(&mut self, task: &Task, names: Vec<String>) {
        if let Role::Bad(i) = task.role {
            if let Some(bad) = self.bad.get_mut(i) {
                bad.1 = true;
            }
            return;
        }
        self.files.problems.extend(alike(names.clone()).iter().map(|[a, b]| same_but_for_case(&task.folder, a, b)));
        match &task.role {
            Role::Module(module) => {
                let folder = if module.is_empty() { format!("{SOURCE}/") } else { format!("{SOURCE}/{}/", module.replace('.', "/")) };
                let files = names.into_iter().map(|name| format!("{folder}{name}")).collect();
                self.files.modules.push(Module { name: module.clone(), files });
            }
            Role::Bin | Role::Bad(_) => {
                self.files.programs.extend(names.into_iter().map(|name| Program {
                    file: format!("{SOURCE}/{BIN}/{name}"),
                    name: name.strip_suffix(".rok").unwrap_or(&name).into(),
                }));
            }
        }
    }
}

impl Listed {
    fn of(disk: &impl Disk, folder: &Path) -> Listed {
        let mut listed = Listed::default();
        let entries = match disk.entries(folder) {
            Ok(entries) => entries,
            Err(e) => {
                listed.problems.push(Problem::unread(folder, e.to_string()));
                return listed;
            }
        };
        for entry in entries {
            match entry {
                Ok(entry) => listed.entry(folder, entry),
                Err(e) => listed.problems.push(Problem::unread(folder, e.to_string())),
            }
        }
        if listed.separate.is_some() {
            // Whatever is wrong in there is no business of this project, but for the name of its `rok.toml`.
            listed.problems.retain(|p| p.code == Some(Code::LetterCase.as_str()));
        }
        listed.files.sort_unstable();
        listed
    }

    fn entry(&mut self, folder: &Path, Entry { name, kind }: Entry) {
        if name.eq_ignore_ascii_case(PROJECT_FILE) {
            if name != PROJECT_FILE {
                self.problems.push(misnamed(&folder.join(name), PROJECT_FILE));
            }
            self.separate = Some(Why::Project);
        } else if name == ".git" {
            self.separate = self.separate.or(Some(Why::Repository));
        } else if name.as_encoded_bytes().starts_with(b".") {
            // Hidden: an editor's, a version control system's, or what macOS puts beside a file on other disks.
        } else {
            let is_rok = Path::new(&name).extension() == Some(OsStr::new("rok"));
            match kind {
                Kind::Folder => self.folders.push(name),
                Kind::Link if is_rok || name.to_str().is_some_and(is_name) => self.links.push(folder.join(name)),
                Kind::File if is_rok => match name.into_string() {
                    Ok(name) => self.files.push(name),
                    Err(name) => self.problems.push(Problem::unread(folder.join(name), "the file's name isn't UTF-8")),
                },
                Kind::File | Kind::Link | Kind::Other => {}
            }
        }
    }
}

/// Pairs of names that differ in letter case only, each name with the one before it.
fn alike(names: Vec<String>) -> Vec<[String; 2]> {
    let mut names: Vec<_> = names.into_iter().map(|name| (name.to_lowercase(), name)).collect();
    names.sort_unstable();
    let pairs = names.windows(2).filter_map(|pair| match pair {
        [a, b] if a.0 == b.0 => Some([a.1.clone(), b.1.clone()]),
        _ => None,
    });
    pairs.collect()
}

fn same_but_for_case(folder: &Path, a: &str, b: &str) -> Problem {
    let message = format!("`{a}` and `{b}` differ only in upper and lower case: many disks take them for one");
    let mut problem = Problem::new(Code::LetterCase, folder.join(b), message);
    problem.related.push((Place { path: folder.join(a), span: None }, "the other one".into()));
    problem
}

/// Each folder in `optimize` has to have code, in it or below it: a misspelt one would only make the program slow.
fn check_folders(optimize: &List, project: &Project, files: &mut Files) {
    let known: OnceLock<HashSet<&str>> = OnceLock::new();
    let mut problems = Vec::new();
    for (n, (folder, at)) in optimize.entries.iter().filter(|(folder, _)| !files.has_code(folder)).enumerate() {
        let known = known.get_or_init(|| {
            let above = |m: &'_ str| m.match_indices('.').map(|(i, _)| i).collect::<Vec<_>>();
            let modules = files.modules.iter().map(|m| m.name.as_str());
            modules.flat_map(|m| above(m).into_iter().filter_map(move |i| m.get(..i)).chain([m])).collect()
        });
        let near = if n < HINTS { closest(folder, known.iter().copied()) } else { None };
        let hint = near.map_or_default(|near| format!(": did you mean `{near}`?"));
        let message = format!("no folder `src/{}` has code{hint}", folder.replace('.', "/"));
        let mut problem = Problem::new(Code::NoSuchFolder, project.folder.join(PROJECT_FILE), message);
        problem.at.span = Some(*at);
        if let Some(near) = near {
            problem.suggest(false, *at, near.into());
        }
        problems.push(problem);
    }
    files.problems.extend(problems);
}

/// Puts the program of `src/main.rok` before the others, if there is that file.
fn add_main(project: &Project, files: &mut Files) {
    let source = files.modules.first().filter(|m| m.name.is_empty());
    if !source.is_some_and(|m| m.files.iter().any(|f| f == MAIN)) {
        return;
    }
    let path = project.folder.join(PROJECT_FILE);
    let Some(name) = project.name() else {
        files.problems.push(Problem::unread(path, "the program needs a `name`: its folder has none that rok can use"));
        return;
    };
    let lower = name.to_lowercase();
    if let Some(other) = files.programs.iter().find(|p| p.name.to_lowercase() == lower) {
        let from = if project.settings.name.is_some() { "`name` in" } else { "its folder, for want of a `name` in" };
        let message = format!("the program of `{MAIN}` is called `{name}` too, after {from} `{PROJECT_FILE}`");
        let mut problem = Problem::new(Code::ProgramTwice, project.folder.join(&other.file), message);
        let span = project.settings.name.as_ref().map(|name| name.span);
        problem.related.push((Place { path, span }, "its name comes from here".into()));
        files.problems.push(problem);
    }
    files.programs.insert(0, Program { name: name.into(), file: MAIN.into() });
}

/// `work` on each of `items`, in their order, on up to `threads` threads if there are enough of them.
fn on_threads<T: Sync, R: Send + Sync>(threads: usize, items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let threads = threads.min(items.len().div_ceil(FOLDERS_FOR_A_THREAD));
    if threads <= 1 {
        return items.iter().map(work).collect();
    }
    let done: Vec<OnceLock<R>> = items.iter().map(|_| OnceLock::new()).collect();
    let next = AtomicUsize::new(0);
    let run = || {
        while let Some((item, done)) = {
            let i = next.fetch_add(1, Ordering::Relaxed);
            items.get(i).zip(done.get(i))
        } {
            let _ = done.set(work(item));
        }
    };
    std::thread::scope(|scope| {
        for _ in 1..threads {
            // Without another thread, this one does it all.
            let _ = std::thread::Builder::new().spawn_scoped(scope, run);
        }
        run();
    });
    done.into_iter().filter_map(OnceLock::into_inner).collect()
}
