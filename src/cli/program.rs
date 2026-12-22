//! From rok files to an executable in memory: what `check`, `build` and `run` share. The files make one program, and
//! nothing here touches the disk.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use super::{Context, Diagnostic, Edit, Exit, Fix, Related, Source};
use crate::artifact::{ArtifactId, Artifacts, Origin};
use crate::check::{Code, Place, SigKind, Ty};
use crate::codegen::arm64::runtime::{self, Rt, Used};
use crate::link::{Image, Options};
use crate::lower::Refused;
use crate::query::{CODE_TARGET, Db, DefId, FileId, Form, Namespace, NoCode, Note, Shown, ShownFix, View, symbol_name};
use crate::syntax::{self, NodeId, Span, TooLarge};

/// Room for a patch to put larger functions in. `rok build` always links everything, so it would only make each program
/// 128 KiB larger.
const SPARE: u32 = 0;

/// Below this much code, starting a thread takes longer than what it would hash.
const CODE_FOR_THREADS: usize = 1 << 20;

const MISTAKE: &str = "the compiler made a mistake here, so nothing is built: please report it";

/// The files of one program.
#[derive(Default)]
pub struct Program {
    db: Db,
    /// Each file's path as it was named or found, by its [`FileId`].
    paths: Vec<PathBuf>,
    /// The names the database knows them by.
    names: HashSet<String>,
}

/// Something that is wrong with the code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fault {
    pub file: FileId,
    pub span: Span,
    what: What,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum What {
    Said(String),
    Syntax(syntax::Diagnostic),
    /// A mistake in the compiler, not in the program.
    Mistake,
    /// Number `nth` of what type checking says of a definition, whose message takes a search of all names: it is made when it is
    /// shown.
    Checked(DefId, usize),
    /// The same of borrow checking.
    Borrowed(DefId, usize),
}

impl Program {
    pub fn new() -> Program {
        Program::default()
    }

    /// Adds a file. No two may be the same one.
    pub fn add(&mut self, path: &Path, text: String) {
        let mut name = name(path);
        while !self.names.insert(name.clone()) {
            // Only paths that aren't UTF-8 can look the same.
            name.insert_str(0, "@/");
        }
        let id = self.db.set_source(&name, text).expect("a name made of plain parts");
        debug_assert_eq!(id.0 as usize, self.paths.len());
        self.paths.push(path.to_path_buf());
    }

    /// Its files, as they were named or found.
    pub(super) fn paths(&self) -> &[PathBuf] {
        &self.paths
    }

    /// The program as of now, to ask of.
    pub fn view(&mut self) -> View<'_> {
        self.db.sync()
    }

    /// Reports everything that is wrong with the program. `whole` is false if a file of it couldn't be read: then only the
    /// syntax is looked at, since names may be missing for that reason.
    pub(super) fn report(&mut self, whole: bool, context: &mut Context) -> Exit {
        let view = self.db.sync();
        let mut exit = Exit::Done;
        for &file in view.files() {
            if view.parse_file(file).is_some_and(|p| p.tree.is_none()) {
                exit = context.failed(&self.paths[file.0 as usize], &TooLarge);
            }
            let tree = view.parse_file(file).and_then(|p| p.tree.as_ref());
            context.unkept(tree.map_or(0, |tree| tree.omitted()));
        }
        let faults = faults(view, whole && exit == Exit::Done);
        exit.max(show(view, &self.paths, &faults, context))
    }

    /// Reports what is wrong when `rok run` runs it: the program stopped at a node of a function. The answer is false if
    /// there is no such function.
    pub(super) fn stopped(&mut self, stop: &Stop<'_>, context: &mut Context) -> bool {
        let view = self.db.sync();
        let def = functions(view).find(|&d| symbol_name(view.def_key(d).name) == stop.symbol);
        let place = |def| {
            // The whole function is where the runtime stopped, after `main` had returned: its name is enough.
            let root = view.def_form(def).ok()?.root()?;
            if NodeId(stop.node) == root { at_name(view, def) } else { view.node_span(def, NodeId(stop.node)) }
        };
        let Some((def, (file, span))) = def.and_then(|d| Some((d, place(d)?))) else { return false };
        let said = format!("the program stopped in `{}`: {}", view.def_key(def).name, stop.why);
        show(view, &self.paths, &[Fault { file, span, what: What::Said(said) }], context);
        true
    }

    /// Makes the executable. `name` goes into its signature.
    pub(super) fn link(&mut self, name: &str, context: &mut Context) -> Result<Image, Exit> {
        let view = self.db.sync();
        link(view, name).map_err(|e| match e {
            NoProgram::Faults(faults) => show(view, &self.paths, &faults, context),
            NoProgram::NoMain => {
                // There is a file, or there would be no program.
                let others = self.paths.len().saturating_sub(1);
                let more = if others == 0 { String::new() } else { format!(", nor in the other files, {others} of them") };
                let first = self.paths.first().map_or(Path::new(""), PathBuf::as_path);
                context.failed(first, &format!("there is no function `main` here to start in{more}"));
                Exit::Source
            }
            NoProgram::Broken(why) => context.failed_at_all(format!("{MISTAKE} ({why})"), Exit::Source),
        })
    }
}

/// The name the database knows a file by. It must be inside a workspace, and a path on the command line may lead anywhere.
/// It decides the order of the files, and reaches no output.
fn name(path: &Path) -> String {
    let part = |c: Component<'_>| match c {
        Component::CurDir => None,
        Component::ParentDir => Some("@up".into()),
        Component::RootDir => Some("@root".into()),
        Component::Prefix(_) | Component::Normal(_) => Some(c.as_os_str().to_string_lossy().replace('\\', "@")),
    };
    let name = path.components().filter_map(part).collect::<Vec<_>>().join("/");
    // As in `a:b.rok`, which would be a path on another drive.
    if name.as_bytes().get(1) == Some(&b':') { format!("@/{name}") } else { name }
}

fn definitions(view: View<'_>) -> impl Iterator<Item = DefId> {
    view.files().iter().flat_map(move |&f| view.items(f).defs.iter().copied())
}

fn functions(view: View<'_>) -> impl Iterator<Item = DefId> {
    definitions(view).filter(move |&d| view.def_key(d).ns == Namespace::Value)
}

/// Where a definition's name is.
fn at_name(view: View<'_>, def: DefId) -> Option<(FileId, Span)> {
    view.place_span(def, Place::ITEM)
}

/// Everything that is wrong with the program, by file, in the order the files were added, and then by place. `whole` as in
/// [`Program::report`]. Of a file's syntax errors, those its tree keeps. A syntax error in a comment is only here, not in what the queries say of a definition.
pub fn faults(view: View<'_>, whole: bool) -> Vec<Fault> {
    let mut found = Vec::new();
    for &file in view.files() {
        let tree = view.parse_file(file).and_then(|p| p.tree.as_ref());
        let errors = tree.iter().flat_map(|t| t.diagnostics());
        found.extend(errors.map(|&e| Fault { file, span: e.span, what: What::Syntax(e) }));
    }
    // What isn't built yet may define names, so without it others would seem to be missing.
    let built = !found.iter().any(|f| matches!(f.what, What::Syntax(e) if e.code == syntax::Code::NotBuilt));
    if whole && built {
        view.check();
        for def in definitions(view) {
            let (Ok(checked), Ok(borrows)) = (view.type_check(def), view.borrow_check(def)) else {
                found.extend(mistake(at_name(view, def)));
                continue;
            };
            // Borrow checking says nothing of a definition in which type checking found something.
            let types = checked.diagnostics.iter().enumerate().map(|(nth, d)| (d, What::Checked(def, nth)));
            let borrows = borrows.diagnostics.iter().enumerate().map(|(nth, d)| (d, What::Borrowed(def, nth)));
            for (d, what) in types.chain(borrows) {
                let place = view.place_span(def, d.at);
                found.extend(place.map(|(file, span)| Fault { file, span, what }));
            }
        }
        // Only what is right is lowered.
        if found.is_empty() {
            view.lower();
            found.extend(functions(view).filter_map(|def| refused(view, def)));
        }
    }
    found.sort_by_key(|f| (f.file, f.span.start));
    found
}

fn said(place: Option<(FileId, Span)>, message: impl Into<String>) -> Option<Fault> {
    let (file, span) = place?;
    Some(Fault { file, span, what: What::Said(message.into()) })
}

/// The compiler is wrong here, not the program: `R0901`.
fn mistake(place: Option<(FileId, Span)>) -> Option<Fault> {
    let (file, span) = place?;
    Some(Fault { file, span, what: What::Mistake })
}

/// Why a function in a program without an error has no MIR.
fn refused(view: View<'_>, def: DefId) -> Option<Fault> {
    let why = match view.mir(def) {
        Ok(lowered) => lowered.0.as_ref().err()?,
        Err(_) => return mistake(at_name(view, def)),
    };
    match *why {
        Refused::Mistake(node) => mistake(view.node_span(def, node)),
        Refused::TooDeep(def) => said(at_name(view, def), format!("this has a type more than {} deep", crate::lower::MAX_NESTING)),
        Refused::TooDeepHere(node) => {
            said(view.node_span(def, node), format!("the type of this is more than {} deep", crate::lower::MAX_NESTING))
        }
        Refused::TooLarge => said(at_name(view, def), "this function is too large to compile"),
        Refused::NoBody => mistake(at_name(view, def)),
    }
}

/// Reports faults, as many of each file as there is room for.
fn show(view: View<'_>, paths: &[PathBuf], faults: &[Fault], context: &mut Context) -> Exit {
    let mut sources = Sources { view, paths, open: HashMap::new() };
    for of_file in faults.chunk_by(|a, b| a.file == b.file) {
        for fault in &of_file[..context.room(of_file.len())] {
            let diagnostic = match &fault.what {
                What::Said(message) => sources.of(fault.file).error(fault.span, message),
                What::Syntax(error) => sources.of(fault.file).syntax(error),
                What::Mistake => sources.mistake(fault),
                What::Checked(def, nth) | What::Borrowed(def, nth) => {
                    let types = matches!(fault.what, What::Checked(..));
                    let checked = if types { view.type_check(*def) } else { view.borrow_check(*def) };
                    match checked.ok().and_then(|c| view.show(*def, c.diagnostics.get(*nth)?)) {
                        Some(shown) => sources.shown(shown),
                        None => sources.mistake(fault),
                    }
                }
            };
            context.complain(&diagnostic.to_string());
            context.diagnostics.push(diagnostic);
        }
    }
    if faults.is_empty() { Exit::Done } else { Exit::Source }
}

/// The files that diagnostics show a part of.
struct Sources<'v> {
    view: View<'v>,
    paths: &'v [PathBuf],
    open: HashMap<FileId, Source<'v>>,
}

impl<'v> Sources<'v> {
    fn of(&mut self, file: FileId) -> &mut Source<'v> {
        let (view, paths) = (self.view, self.paths);
        self.open.entry(file).or_insert_with(|| Source::new(&paths[file.0 as usize], text(view, file)))
    }

    fn mistake(&mut self, fault: &Fault) -> Diagnostic {
        let mut diagnostic = self.of(fault.file).error(fault.span, MISTAKE);
        diagnostic.code = Some(Code::Internal.as_str());
        diagnostic
    }

    fn shown(&mut self, shown: Shown) -> Diagnostic {
        let Shown { code, main, related, fix } = shown;
        let mut diagnostic = self.of(main.file).error(main.span, main.message);
        diagnostic.code = Some(code.as_str());
        diagnostic.related = related.into_iter().map(|n| Related { place: self.of(n.file).place(n.span), message: n.message }).collect();
        diagnostic.fix = fix.map(|ShownFix { message, edits }| {
            let edit = |n: Note| Edit { place: self.of(n.file).place(n.span), replacement: n.message };
            Fix { message, edits: edits.into_iter().map(edit).collect() }
        });
        diagnostic
    }
}

fn text(view: View<'_>, file: FileId) -> &str {
    view.parse_file(file).map_or("", |p| &p.text)
}

/// Why a program without faults can't be made.
#[derive(Debug)]
pub enum NoProgram {
    /// Functions there is no code for.
    Faults(Vec<Fault>),
    NoMain,
    /// The compiler's own mistake.
    Broken(String),
}

/// Makes the executable of a program that has no [`faults`], for [`CODE_TARGET`]. `name` goes into its signature. The same
/// files, in whatever order they were added, make the same bytes.
pub fn link(view: View<'_>, name: &str) -> Result<Image, NoProgram> {
    let broken = |e: &dyn std::fmt::Display| NoProgram::Broken(e.to_string());
    let main = functions(view).find(|&d| view.def_key(d).name == "main").ok_or(NoProgram::NoMain)?;
    view.generate();
    let (mut objects, mut faults) = (Vec::new(), Vec::new());
    for def in functions(view) {
        match view.codegen(def).map(|made| &made.0) {
            Ok(Ok(object)) => objects.push(object),
            Ok(Err(NoCode::BackEnd(e))) => faults.extend(said(at_name(view, def), e.to_string())),
            Ok(Err(NoCode::NoMir)) | Err(_) => faults.extend(mistake(at_name(view, def))),
        }
    }
    if !faults.is_empty() {
        faults.sort_by_key(|f| (f.file, f.span.start));
        return Err(NoProgram::Faults(faults));
    }

    let mut store = Artifacts::new(CODE_TARGET);
    for object in &objects {
        object.add_to(&mut store, &mut |store, def| view.symbol(store, def)).map_err(|e| broken(&e))?;
    }
    let mut ids: Vec<ArtifactId> = store.ids().collect();
    let main_symbol = view.symbol(&mut store, main).map_err(|e| broken(&e))?;
    let used = objects.iter().fold(Used::default(), |all, object| all.and(object.used()));
    // If `main` returns a number, that is the exit code. One that can't be stops the program, at all of `main`.
    let gives_number = view.signature(main).is_ok_and(|s| matches!(s.kind, SigKind::Fn { ret, .. } if ret != Ty::UNIT));
    let node = view.def_form(main).ok().and_then(Form::root).filter(|_| gives_number);
    let runtime = match node {
        Some(node) => runtime::add_to_with_number(&mut store, main_symbol, node.0, used),
        None => runtime::add_to(&mut store, main_symbol, used),
    };
    ids.extend(runtime.map_err(|e| broken(&e))?);
    let entry = store.intern(Rt::Start.name(), Origin::Rok).map_err(|e| broken(&e))?;

    let code: usize = objects.iter().map(|o| o.bytes().len()).sum();
    let threads = if code < CODE_FOR_THREADS { 1 } else { std::thread::available_parallelism().map_or(1, usize::from).min(8) };
    let identifier = &name[..name.floor_char_boundary(255)];
    let options = Options { entry, identifier, spare: SPARE, threads };
    Image::link(&[&store], &ids, &options).map(|(image, _)| image).map_err(|e| broken(&e))
}

/// What a program that stopped itself wrote last: `panic: WHY at node NODE of SYMBOL`, a node of the function's tree
/// (docs/codegen.md).
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Stop<'a> {
    why: &'a str,
    node: u32,
    symbol: &'a str,
}

/// How that line starts.
pub(super) const PANIC: &str = "panic: ";

impl<'a> Stop<'a> {
    pub(super) fn read(line: &'a [u8]) -> Option<Stop<'a>> {
        let line = std::str::from_utf8(line).ok()?.strip_prefix(PANIC)?.strip_suffix('\n')?;
        // From the end: a message may hold any words.
        let (rest, symbol) = line.rsplit_once(" of ")?;
        let (why, node) = rest.rsplit_once(" at node ")?;
        Some(Stop { why, node: node.parse().ok()?, symbol })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_path_gets_a_name_inside_the_workspace() {
        let all = ["a.rok", "/a.rok", "../a.rok", "../../a.rok", "x/../a.rok", "a:b.rok", "\\", "...rok", "é/a.rok"];
        let mut program = Program::new();
        for (i, path) in all.iter().enumerate() {
            program.add(Path::new(path), format!("fn f{i}() {{}}"));
        }
        assert_eq!(program.view().files().len(), all.len());
        assert_eq!(functions(program.view()).count(), all.len());
        assert_eq!(name(Path::new("./src//a.rok")), "src/a.rok");
    }

    #[cfg(unix)]
    #[test]
    fn two_files_whose_names_look_the_same_are_two() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt as _;
        let mut program = Program::new();
        for (path, text) in [(&b"\xff"[..], "fn a() {}"), (b"\xfe", "fn b() {}"), (b"\xfd", "fn c() {}")] {
            program.add(Path::new(OsStr::from_bytes(path)), text.into());
        }
        assert_eq!(functions(program.view()).count(), 3);
    }

    #[test]
    fn the_last_words_of_a_program_are_read_from_their_end() {
        let stop = |why, node, symbol| Some(Stop { why, node, symbol });
        assert_eq!(Stop::read(b"panic: integer overflow at node 57 of f\n"), stop("integer overflow", 57, "f"));
        assert_eq!(Stop::read(b"panic: 3 of 4 at node 1 of x at node 2 of rok._g\n"), stop("3 of 4 at node 1 of x", 2, "rok._g"));
        for no in ["", "panic: \n", "panic: x at node 1 of f", "panic: x at node -1 of f\n", "Panic: x at node 1 of f\n"] {
            assert_eq!(Stop::read(no.as_bytes()), None, "{no}");
        }
    }
}
