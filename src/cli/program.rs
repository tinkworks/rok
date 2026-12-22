//! From rok files to an executable in memory: what `check`, `build` and `run` share. The files make one program, and
//! nothing here touches the disk.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use super::{Context, Diagnostic, Edit, Exit, Fix, Related, Source};
use crate::artifact::{ArtifactId, Artifacts, Origin};
use crate::check::{self, BinOp, Code, ExprId, ExprKind, Place, ScalarKind, SigKind, Suggestion, Ty, TypeKind, Unknown};
use crate::codegen::arm64::runtime::{self, Rt, Used};
use crate::fixes::{self, Fixed, Why};
use crate::link::{Image, Options};
use crate::lower::Refused;
use crate::query::{CODE_TARGET, Db, DefId, FileId, Form, Namespace, NoCode, Note, Shown, ShownFix, View, nearer, symbol_name};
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
    /// Once [`Program::fix`] has run, why it left what it did.
    left: Option<Leaving>,
}

/// Why `rok fix` left suggestions.
enum Leaving {
    /// All of them.
    All(String),
    /// Those of each file, in its text of now. It has every one that is suggested there.
    Some(HashMap<FileId, Vec<fixes::Left>>),
}

/// A file that fixes were made in, though not on disk.
pub(super) struct Mended {
    pub(super) file: FileId,
    pub(super) before: String,
    pub(super) fixed: Fixed,
}

/// Something that is wrong with the code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fault {
    pub file: FileId,
    pub span: Span,
    what: What,
}

/// What a [`Fault`] says, before a command or the language server puts it in its own terms.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Words {
    /// What isn't about the program's rules has none.
    pub(crate) code: Option<&'static str>,
    pub(crate) main: Note,
    pub(crate) related: Vec<Note>,
    pub(crate) fix: Option<ShownFix>,
    /// Whether the fix can only be what was meant ([`Suggestion::is_safe`]).
    pub(crate) safe: bool,
}

/// How many unknown names of a file get a "did you mean": each is compared with every name there is.
const HINTS: usize = 20;

/// The defined names that unknown ones are close to, once looked for. Right for one [`View`], and for a file's faults in their order.
#[derive(Default)]
pub(crate) struct Near {
    found: HashMap<UnknownName, Option<String>>,
    /// The file that was asked about last, and those of its unknown names that get a "did you mean".
    file: Option<FileId>,
    hinted: HashSet<UnknownName>,
}

impl Near {
    fn of(&mut self, view: View<'_>, file: FileId, u: &Unknown) -> Option<String> {
        if self.file.replace(file) != Some(file) {
            self.hinted.clear();
        }
        let name = (u.ns, u.name.clone());
        if !self.hinted.contains(&name) {
            if self.hinted.len() == HINTS {
                return None;
            }
            self.hinted.insert(name.clone());
        }
        // The closest variable may be another at each use, so it is no part of what is remembered, nor counted.
        let defined = self.found.entry(name).or_insert_with(|| view.near_defined(u.ns, &u.name));
        nearer(u, defined.as_deref())
    }
}

type UnknownName = (Namespace, Box<str>);

impl Fault {
    pub(crate) fn words(&self, view: View<'_>, near: &mut Near) -> Words {
        let plain = |code, message: String| Words {
            code,
            main: Note { file: self.file, span: self.span, message },
            related: Vec::new(),
            fix: None,
            safe: false,
        };
        let mistake = || plain(Some(Code::Internal.as_str()), MISTAKE.into());
        let (def, checked, nth) = match self.what {
            What::Said(ref message) => return plain(None, message.clone()),
            What::Syntax(error) => return plain(Some(error.code.as_str()), error.message.into()),
            What::Mistake => return mistake(),
            What::Checked(def, nth) => (def, view.type_check(def), nth),
            What::Borrowed(def, nth) => (def, view.borrow_check(def), nth),
        };
        let Some(d) = checked.ok().and_then(|c| c.diagnostics.get(nth)) else { return mistake() };
        let Some(Shown { code, main, related, fix }) = view.show_with(def, d, |u| near.of(view, self.file, u)) else { return mistake() };
        Words { code: Some(code.as_str()), main, related, fix, safe: is_safe(d) }
    }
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

    pub(super) fn path(&self, file: FileId) -> &Path {
        &self.paths[file.0 as usize]
    }

    /// Gives a file another text.
    pub(super) fn set(&mut self, file: FileId, text: String) {
        let name = self.db.sync().path(file).to_string();
        self.db.set_source(&name, text).expect("it has this name already");
    }

    /// Makes the fixes that the errors suggest, in the program's own texts. Returns the files that changed.
    pub(super) fn fix(&mut self, options: fixes::Options, context: &Context) -> Vec<Mended> {
        let view = self.db.sync();
        view.check();
        // Names are missing, or may be: of the errors that a tree doesn't keep, one may be about what isn't built.
        if view.files().iter().any(|&f| tree(view, f).is_none_or(|t| t.omitted() > 0)) || !built(view) {
            return Vec::new();
        }
        // If a name could mean two things, so could what the errors say of its uses.
        if let Some(def) = defined_twice(view) {
            let name = view.def_key(def).name;
            self.left =
                Some(Leaving::All(format!("`{name}` is defined more than once, so what it means isn't sure. Is this one program?")));
            return Vec::new();
        }
        // Where the syntax is wrong, what is meant isn't known.
        let wanted = |f: &FileId| !has_syntax_errors(view, *f) && !suggestions(view, *f, &HashSet::new()).is_empty();
        let files: Vec<FileId> = view.files().iter().copied().filter(wanted).collect();
        let (mut mended, mut left) = (Vec::new(), HashMap::new());
        for file in files {
            if context.cancelled() {
                break;
            }
            // `None` if the fixes made the text too large for a tree.
            let Some((before, mut fixed)) = self.fix_file(file, options) else { continue };
            left.insert(file, std::mem::take(&mut fixed.left));
            if !fixed.applied.is_empty() {
                mended.push(Mended { file, before, fixed });
            }
        }
        self.left = Some(Leaving::Some(left));
        mended
    }

    /// One file's text as it was, and what the fixes made of it.
    fn fix_file(&mut self, file: FileId, options: fixes::Options) -> Option<(String, Fixed)> {
        let view = self.db.sync();
        let before = text(view, file).to_string();
        // What type checking says of each definition of the file. Borrow checking only begins when that is nothing, so what it finds
        // then is no error that a fix brought.
        let errors = |view: View<'_>| -> Vec<Vec<(Code, Option<Suggestion>)>> {
            let of = |d: &check::Diagnostic| (d.code, d.suggestion().filter(|s| s.is_safe()));
            let defs = view.items(file).defs.iter();
            defs.map(|&def| view.type_check(def).map_or(Vec::new(), |c| c.diagnostics.iter().map(of).collect())).collect()
        };
        let had = errors(view);
        let mut held = HashSet::new();
        loop {
            let fixed = fixes::fix(&before, options, |now| {
                self.set(file, now.to_string());
                suggestions(self.db.sync(), file, &held)
            });
            let Ok(fixed) = fixed else {
                self.set(file, before);
                return None;
            };
            self.set(file, fixed.text.clone());
            if options.also_unsafe {
                return Some((before, fixed));
            }
            let known = held.len();
            // In any round: the error may only show once another fix is made.
            let said_u64 = fixed.applied.iter().any(|f| f.code == Some(Code::Mismatch.as_str()));
            for (i, (had, has)) in had.iter().zip(&errors(self.db.sync())).enumerate() {
                let safe: Vec<Suggestion> = had.iter().filter_map(|e| e.1).filter(|&s| !held.contains(&(i, s))).collect();
                // Each has to take one error away, and not to put another in its place. What only an unused variable used is
                // unused without it: that is no new mistake, so none of these errors counts.
                let others = |all: &[(Code, Option<Suggestion>)]| all.iter().filter(|e| e.0 != Code::UnusedVariable).count();
                let gone = safe.iter().filter(|&&s| s != Suggestion::Unused).count();
                if !safe.is_empty() && others(has) + gone > others(had) {
                    held.extend(safe.iter().map(|&s| (i, s)));
                }
                // That a number is a `u64` is sure only if all of the definition agrees: a later use may need the `i64`, or an
                // error that is left be about it.
                let disagrees = || has.iter().any(|e| matches!(e.0, Code::Mismatch | Code::BadOperand | Code::LiteralOutOfRange));
                if said_u64 && (disagrees() || counts_down(self.db.sync(), file, i)) {
                    held.insert((i, Suggestion::SayU64));
                }
            }
            if held.len() == known {
                return Some((before, fixed));
            }
        }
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
        let whole = whole && exit == Exit::Done;
        let faults = faults(view, whole);
        exit = exit.max(show(view, &self.paths, self.left.as_ref(), &faults, context));
        if whole && !built(view) {
            context.complain(&format!("rok {}: names and types were not checked: a part of the program isn't built yet", context.command));
        }
        exit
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
        show(view, &self.paths, None, &[Fault { file, span, what: What::Said(said) }], context);
        true
    }

    /// Where a node of the tree of a function is, by its symbol: `path:line:column`. For the lines that `debug` writes.
    pub(super) fn places(&mut self) -> impl Fn(&str, u32) -> Option<String> + Sync {
        let (view, paths) = (self.db.sync(), &self.paths);
        move |symbol, node| {
            let def = functions(view).find(|&d| symbol_name(view.def_key(d).name) == symbol)?;
            let (file, span) = view.node_span(def, NodeId(node))?;
            Some(Sources { view, paths, left: None, open: HashMap::new() }.of(file).place(span).to_string())
        }
    }

    /// Makes the executable. `name` goes into its signature.
    pub(super) fn link(&mut self, name: &str, context: &mut Context) -> Result<Image, Exit> {
        let view = self.db.sync();
        link(view, name).map_err(|e| unmade(view, &self.paths, e, context))
    }

    /// Makes the executable of a release build, for x86-64 Linux.
    #[cfg(feature = "cranelift")]
    pub(super) fn link_release(&mut self, context: &mut Context) -> Result<Vec<u8>, Exit> {
        let view = self.db.sync();
        link_release(view).map_err(|e| unmade(view, &self.paths, e, context))
    }
}

/// Says why there is no executable.
fn unmade(view: View<'_>, paths: &[PathBuf], e: NoProgram, context: &mut Context) -> Exit {
    match e {
        NoProgram::Faults(faults) => show(view, paths, None, &faults, context),
        NoProgram::NoMain => {
            // There is a file, or there would be no program.
            let others = paths.len().saturating_sub(1);
            let more = if others == 0 { String::new() } else { format!(", nor in the other files, {others} of them") };
            let first = paths.first().map_or(Path::new(""), PathBuf::as_path);
            context.failed(first, &format!("there is no function `main` here to start in{more}"));
            Exit::Source
        }
        NoProgram::Broken(why) => context.failed_at_all(format!("{MISTAKE} ({why})"), Exit::Source),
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

/// Whether rok can read all that the program is written with. What isn't built yet may define names, so without it others
/// would seem to be missing, or to be something else.
pub(crate) fn built(view: View<'_>) -> bool {
    let not_built = |d: &syntax::Diagnostic| d.code == syntax::Code::NotBuilt;
    !view.files().iter().filter_map(|&f| tree(view, f)).any(|t| t.diagnostics().iter().any(not_built))
}

/// Everything that is wrong with the program, by file, in the order the files were added, and then by place. `whole` as in
/// [`Program::report`]. Of a file's syntax errors, those its tree keeps. A syntax error in a comment is only here, not in what the queries say of a definition.
pub fn faults(view: View<'_>, whole: bool) -> Vec<Fault> {
    faults_while(view, whole, &|| true).unwrap_or_default()
}

/// [`faults`] for as long as `go_on` says so; `None` if it stopped. What was checked by then isn't checked again.
pub(crate) fn faults_while(view: View<'_>, whole: bool, go_on: &(dyn Fn() -> bool + Sync)) -> Option<Vec<Fault>> {
    let mut found = Vec::new();
    for &file in view.files() {
        let tree = view.parse_file(file).and_then(|p| p.tree.as_ref());
        let errors = tree.iter().flat_map(|t| t.diagnostics());
        found.extend(errors.map(|&e| Fault { file, span: e.span, what: What::Syntax(e) }));
    }
    if whole && built(view) {
        if !view.check_while(go_on) {
            return None;
        }
        for def in definitions(view) {
            faults_of(view, def, &mut found);
        }
        // Only what is right is lowered.
        if found.is_empty() {
            if !view.lower_while(go_on) {
                return None;
            }
            found.extend(functions(view).filter_map(|def| refused(view, def)));
        }
    }
    found.sort_by_key(|f| (f.file, f.span.start));
    Some(found)
}

/// What type and borrow checking find in a definition.
fn faults_of(view: View<'_>, def: DefId, found: &mut Vec<Fault>) {
    let (Ok(checked), Ok(borrows)) = (view.type_check(def), view.borrow_check(def)) else {
        found.extend(mistake(at_name(view, def)));
        return;
    };
    // Borrow checking says nothing of a definition in which type checking found something.
    let types = checked.diagnostics.iter().enumerate().map(|(nth, d)| (d, What::Checked(def, nth)));
    let borrows = borrows.diagnostics.iter().enumerate().map(|(nth, d)| (d, What::Borrowed(def, nth)));
    for (d, what) in types.chain(borrows) {
        let place = view.place_span(def, d.at);
        found.extend(place.map(|(file, span)| Fault { file, span, what }));
    }
}

/// Those of [`faults`] in a whole program that have a fix and meet `at`, or touch it. Only the definitions there are checked.
pub(crate) fn fixable_at(view: View<'_>, file: FileId, at: Span) -> Vec<Words> {
    if !built(view) {
        return Vec::new();
    }
    let mut found = Vec::new();
    for def in view.defs_at(file, at) {
        faults_of(view, def, &mut found);
    }
    found.retain(|f| f.span.start <= at.end && f.span.end >= at.start);
    found.sort_by_key(|f| f.span.start);
    let mut near = Near::default();
    let mut words: Vec<Words> = found.iter().map(|f| f.words(view, &mut near)).filter(|w| w.fix.is_some()).collect();
    // As `rok fix` makes them.
    for edit in words.iter_mut().filter_map(|w| w.fix.as_mut()).flat_map(|f| &mut f.edits) {
        edit.span = whole_lines(text(view, edit.file), edit);
    }
    words
}

/// The fixes that `rok fix` would make in a file of a whole program. The database has the texts it had.
pub(crate) fn made_by_fix(db: &mut Db, file: FileId) -> Vec<fixes::Fix> {
    let view = db.sync();
    if has_syntax_errors(view, file)
        || !built(view)
        || view.files().iter().any(|&f| tree(view, f).is_none())
        || defined_twice(view).is_some()
    {
        return Vec::new();
    }
    let mut program = Program { db: std::mem::take(db), ..Program::default() };
    let fixed = program.fix_file(file, fixes::Options::default());
    let applied = fixed.map_or(Vec::new(), |(before, fixed)| {
        program.set(file, before);
        fixed.applied
    });
    *db = program.db;
    applied
}

/// A definition whose name another has too. Several programs in one folder each have a `main`: that gives no `u64` and no
/// array, so it misleads no safe fix.
fn defined_twice(view: View<'_>) -> Option<DefId> {
    definitions(view).find(|&def| {
        let found = view.type_check(def).is_ok_and(|c| c.diagnostics.iter().any(|d| d.code == Code::DefinedTwice));
        found && view.def_key(def).name != "main"
    })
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
fn show(view: View<'_>, paths: &[PathBuf], left: Option<&Leaving>, faults: &[Fault], context: &mut Context) -> Exit {
    let mut sources = Sources { view, paths, left, open: HashMap::new() };
    let mut near = Near::default();
    for of_file in faults.chunk_by(|a, b| a.file == b.file) {
        for fault in &of_file[..context.room(of_file.len())] {
            let diagnostic = sources.shown(fault.words(view, &mut near));
            context.complain(&diagnostic.to_string());
            context.diagnostics.push(diagnostic);
        }
    }
    if faults.is_empty() { Exit::Done } else { Exit::Source }
}

/// Whether an error has a fix that can only be what was meant.
fn is_safe(d: &check::Diagnostic) -> bool {
    d.suggestion().is_some_and(Suggestion::is_safe)
}

/// Whether the `i`th definition of a file takes something from a `u64`, or asks whether one is below zero. That is no type error,
/// but the number may have been meant to go below zero.
fn counts_down(view: View<'_>, file: FileId, i: usize) -> bool {
    let Some(&def) = view.items(file).defs.get(i) else { return false };
    let Ok(checked) = view.type_check(def) else { return true };
    let Some(body) = checked.body_with_errors() else { return false };
    let is_u64 = |e: ExprId| matches!(body.types.kind(body.expr(e).ty), TypeKind::Scalar(s) if s.kind == ScalarKind::Unsigned);
    let is_zero = |e: ExprId| matches!(body.expr(e).kind, ExprKind::Int { value: 0, .. });
    body.exprs().iter().any(|e| match e.kind {
        ExprKind::AssignOp { op: BinOp::Sub, to, .. } => is_u64(to),
        ExprKind::Binary { op, left, right } => {
            is_u64(left)
                && match op {
                    BinOp::Sub => true,
                    BinOp::Lt | BinOp::Ge => is_zero(right),
                    BinOp::Gt | BinOp::Le => is_zero(left),
                    _ => false,
                }
        }
        _ => false,
    })
}

/// The fixes that the errors in a file suggest, by the errors' places. Those `held`, by the number of their definition in the
/// file, aren't safe here.
fn suggestions(view: View<'_>, file: FileId, held: &HashSet<(usize, Suggestion)>) -> Vec<fixes::Fix> {
    let mut found = Vec::new();
    for (i, &def) in view.items(file).defs.iter().enumerate() {
        let (Ok(types), Ok(borrows)) = (view.type_check(def), view.borrow_check(def)) else { continue };
        for d in types.diagnostics.iter().chain(&borrows.diagnostics).filter(|d| d.fix.is_some()) {
            let Some(Shown { code, main, fix: Some(ShownFix { message, edits }), .. }) = view.show(def, d) else { continue };
            // The engine knows this file's text alone.
            if edits.iter().any(|e| e.file != file) {
                continue;
            }
            let safe = is_safe(d) && !d.suggestion().is_some_and(|s| held.contains(&(i, s)));
            let edits =
                edits.into_iter().map(|n| fixes::Edit { span: whole_lines(text(view, file), &n), replacement: n.message }).collect();
            found.push((main.span.start, fixes::Fix { code: Some(code.as_str()), message, safe, edits }));
        }
    }
    found.sort_by_key(|(at, _)| *at);
    found.into_iter().map(|(_, fix)| fix).collect()
}

/// Where an edit goes. One that takes out all that is on its lines takes the lines too.
fn whole_lines(text: &str, edit: &Note) -> Span {
    let Span { start, end } = edit.span;
    let (Some(before), Some(after)) = (text.get(..start as usize), text.get(end as usize..)) else { return edit.span };
    let blank = |c| matches!(c, ' ' | '\t');
    let indent = before.len() - before.trim_end_matches(blank).len();
    let rest = after.trim_start_matches(blank);
    let line_break = ["\n", "\r\n"].into_iter().find(|b| rest.starts_with(b));
    let alone = before.len() == indent || before[..before.len() - indent].ends_with('\n');
    match line_break {
        Some(b) if edit.message.is_empty() && start < end && alone => {
            let offset = |i: usize| u32::try_from(i).unwrap_or(u32::MAX);
            Span { start: offset(before.len() - indent), end: offset(text.len() - rest.len() + b.len()) }
        }
        _ => edit.span,
    }
}

/// The files that diagnostics show a part of.
struct Sources<'v> {
    view: View<'v>,
    paths: &'v [PathBuf],
    left: Option<&'v Leaving>,
    open: HashMap<FileId, Source<'v>>,
}

impl<'v> Sources<'v> {
    fn of(&mut self, file: FileId) -> &mut Source<'v> {
        let (view, paths) = (self.view, self.paths);
        self.open.entry(file).or_insert_with(|| Source::new(&paths[file.0 as usize], text(view, file)))
    }

    /// Why `rok fix` left this fix; `None` if it didn't run.
    fn why(&self, file: FileId, fix: &ShownFix, safe: bool) -> Option<String> {
        let left = match self.left? {
            Leaving::All(why) => return Some(why.clone()),
            Leaving::Some(left) => left.get(&file).map_or(&[][..], Vec::as_slice),
        };
        let alike = |l: &&fixes::Left| l.fix.message == fix.message;
        let first = fix.edits.first().map(|e| whole_lines(text(self.view, file), e));
        let here = |l: &&fixes::Left| l.fix.edits.first().map(|e| e.span) == first;
        // Those that undid each other have their places in another round's text.
        let why = left.iter().filter(alike).find(here).or_else(|| left.iter().find(alike)).map(|l| l.why);
        Some(match why {
            Some(Why::Unsafe) if safe => {
                "the function would still have errors or count down from a `u64`, so another fix may be meant".into()
            }
            Some(why) => why.to_string(),
            None if has_syntax_errors(self.view, file) => "the file has syntax errors".into(),
            None => "the file was left as it is".into(),
        })
    }

    fn shown(&mut self, words: Words) -> Diagnostic {
        let Words { code, main, related, fix, safe } = words;
        let not_applied = fix.as_ref().and_then(|fix| self.why(main.file, fix, safe));
        let mut diagnostic = self.of(main.file).error(main.span, main.message);
        diagnostic.code = code;
        diagnostic.related = related.into_iter().map(|n| Related { place: self.of(n.file).place(n.span), message: n.message }).collect();
        diagnostic.fix = fix.map(|ShownFix { message, edits }| {
            let edit = |n: Note| Edit { place: self.of(n.file).place(n.span), replacement: n.message };
            Fix { message, edits: edits.into_iter().map(edit).collect(), not_applied }
        });
        diagnostic
    }
}

fn tree(view: View<'_>, file: FileId) -> Option<&syntax::Tree> {
    view.parse_file(file)?.tree.as_deref()
}

fn has_syntax_errors(view: View<'_>, file: FileId) -> bool {
    tree(view, file).is_none_or(|t| !t.diagnostics().is_empty())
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

/// The functions, sorted by their keys. Most names differ in their first 16 bytes, and comparing those as one number is quicker
/// than comparing keys (bench/README.md).
fn in_key_order(view: View<'_>) -> Vec<DefId> {
    let start = |def| {
        let name = view.def_key(def).name.as_bytes();
        let mut start = [0; 16];
        let len = name.len().min(16);
        start[..len].copy_from_slice(&name[..len]);
        u128::from_be_bytes(start)
    };
    let mut all: Vec<(u128, DefId)> = functions(view).map(|def| (start(def), def)).collect();
    all.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| view.def_key(a.1).cmp(&view.def_key(b.1))));
    let all: Vec<DefId> = all.into_iter().map(|(_, def)| def).collect();
    // The names decide only as long as all functions have the same folder.
    debug_assert!(all.is_sorted_by_key(|&def| view.def_key(def)));
    all
}

/// Makes the executable of a program that has no [`faults`], for [`CODE_TARGET`]. `name` goes into its signature. The same
/// definitions make the same bytes, whichever files they are in and in whatever order.
pub fn link(view: View<'_>, name: &str) -> Result<Image, NoProgram> {
    let broken = |e: &dyn std::fmt::Display| NoProgram::Broken(e.to_string());
    let main = functions(view).find(|&d| view.def_key(d).name == "main").ok_or(NoProgram::NoMain)?;
    view.generate();
    let (mut objects, mut faults) = (Vec::new(), Vec::new());
    // By key, which doesn't say where a definition is. So the constants, which come with the functions that use them, have one
    // order too.
    for def in in_key_order(view) {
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
    let node = exit_number(view, main);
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

/// The node of `main` that a program stops at if `main` returns a number that is no exit code, or `None` if it returns
/// nothing.
fn exit_number(view: View<'_>, main: DefId) -> Option<NodeId> {
    let gives_number = view.signature(main).is_ok_and(|s| matches!(s.kind, SigKind::Fn { ret, .. } if ret != Ty::UNIT));
    view.def_form(main).ok().and_then(Form::root).filter(|_| gives_number)
}

/// Functions that make a thread worth starting to compile them.
#[cfg(feature = "cranelift")]
const FUNCTIONS_FOR_A_THREAD: usize = 64;

/// Makes the executable of a release build of a program that has no [`faults`]: optimized x86-64 code for Linux, by
/// Cranelift (docs/cranelift.md), whatever system rok runs on. The functions are compiled on several threads, and the
/// bytes are the same on any number of them, whichever files the definitions are in and in whatever order.
#[cfg(feature = "cranelift")]
pub fn link_release(view: View<'_>) -> Result<Vec<u8>, NoProgram> {
    use crate::codegen::cranelift::{Failed, Parts, executable};

    let main = functions(view).find(|&d| view.def_key(d).name == "main").ok_or(NoProgram::NoMain)?;
    view.lower();
    let mut in_order: Vec<DefId> = functions(view).collect();
    in_order.sort_unstable_by_key(|&def| view.def_key(def));
    let (mut bodies, mut faults) = (Vec::new(), Vec::new());
    for &def in &in_order {
        match view.mir(def).map(|lowered| lowered.body()) {
            Ok(Some(body)) => bodies.push((def, body)),
            Ok(None) | Err(_) => faults.extend(mistake(at_name(view, def))),
        }
    }
    if !faults.is_empty() {
        return Err(NoProgram::Faults(faults));
    }
    let names: HashMap<DefId, String> = in_order.iter().map(|&def| (def, symbol_name(view.def_key(def).name).into_owned())).collect();
    let name = |def: DefId| names.get(&def).cloned().unwrap_or_default();
    let number = exit_number(view, main).map(|node| node.0);
    let parallel = std::thread::available_parallelism().map_or(1, usize::from).min(8);
    let threads = bodies.len().div_ceil(FUNCTIONS_FOR_A_THREAD).clamp(1, parallel);
    executable(Parts { functions: &bodies, name: &name, main, number }, threads).map_err(|e| match e {
        Failed::Functions(failed) => {
            let mut faults: Vec<Fault> = failed.iter().filter_map(|(def, e)| said(at_name(view, *def), e.to_string())).collect();
            faults.sort_by_key(|f| (f.file, f.span.start));
            NoProgram::Faults(faults)
        }
        e => NoProgram::Broken(e.to_string()),
    })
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

/// How a line starts that `debug` writes: `debug at node NODE of SYMBOL: `, and then the value.
pub(super) const DEBUG: &str = "debug at node ";

/// The symbol and the node that such a start names.
pub(super) fn debugged(start: &[u8]) -> Option<(&str, u32)> {
    let (node, symbol) = std::str::from_utf8(start).ok()?.strip_prefix(DEBUG)?.strip_suffix(": ")?.split_once(" of ")?;
    Some((symbol, node.parse().ok()?))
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

    #[test]
    fn functions_are_in_the_order_of_their_keys() {
        // The same first 16 bytes and more, less than 16, and one name that starts another.
        let long = "name_of_16_bytes";
        let ends = ["", "e", "es", "e_b", "e_a", "E", "z", "0"];
        let mut names: Vec<String> = ends.iter().map(|end| format!("{long}{end}")).collect();
        names.extend((1..16).map(|len| long[..len].to_string()));
        names.extend(["b", "B", "_", "name_of_16_bytez", "name_of_15_byte_s"].map(String::from));
        let mut program = Program::new();
        for (i, chunk) in names.chunks(3).enumerate() {
            let text = chunk.iter().fold(String::new(), |text, name| text + "fn " + name + "() {}\n");
            program.add(Path::new(&format!("{}.rok", 9 - i % 10)), text);
        }
        let view = program.view();
        let order: Vec<&str> = in_key_order(view).into_iter().map(|def| view.def_key(def).name).collect();
        let mut by_key: Vec<DefId> = functions(view).collect();
        by_key.sort_by_key(|&def| view.def_key(def));
        assert_eq!(order, by_key.iter().map(|&def| view.def_key(def).name).collect::<Vec<_>>());
        names.sort();
        assert_eq!(order, names);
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

    /// Every fix that the errors of tests/check/err and of the pages of docs/errors suggest, the unsafe ones too: each error that has one goes, and a
    /// program that has no other error is right then.
    #[test]
    fn all_fixes_together_leave_no_error_that_has_one() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/check/err");
        let (mut made, mut right) = (0, 0);
        let files = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path());
        // Those of several files are one here: no name is in two of them.
        let mut corpus: Vec<_> = files.map(|p| (p.display().to_string(), std::fs::read_to_string(&p).unwrap())).collect();
        corpus.sort();
        let pages = crate::explain::all().filter_map(|e| Some((e.code.to_string(), String::from_utf8(e.wrong()?).ok()?)));
        corpus.extend(pages);
        for (name, wrong) in corpus {
            let mut program = Program::new();
            program.add(Path::new("a.rok"), wrong);
            let view = program.view();
            let before = faults(view, true);
            let file = view.files()[0];
            let only_these = before.iter().all(|f| match f.what {
                What::Checked(def, n) => view.type_check(def).unwrap().diagnostics[n].fix.is_some(),
                What::Borrowed(def, n) => view.borrow_check(def).unwrap().diagnostics[n].fix.is_some(),
                _ => false,
            });
            let text = text(view, file).to_string();
            let fixed = fixes::fix(&text, fixes::Options { also_unsafe: true }, |now| {
                program.set(file, now.to_string());
                suggestions(program.view(), file, &HashSet::new())
            });
            let fixed = fixed.unwrap();
            assert_eq!(fixed.left, [], "{name}");
            made += fixed.applied.len();
            program.set(file, fixed.text);
            if only_these && !before.is_empty() {
                assert_eq!(faults(program.view(), true), [], "{name}");
                right += 1;
            }
        }
        println!("{made} fixes, {right} programs right");
        assert!(made > 70 && right > 5, "{made} fixes, {right} programs right");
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
