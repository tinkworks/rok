//! Where the program's machine code comes from in its source, read from the artifacts it was linked from. Nothing
//! is worked out before it is needed, so attaching to a large program stays cheap.
#![deny(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, OnceLock};

use super::arm64::{Flow, flow};
use crate::artifact::{Artifact, ArtifactId, ArtifactKind, Artifacts, NameIndex, SourceMark, SymbolId, hash_name};
use crate::codegen::arm64::runtime::Rt;
use crate::syntax::{self, NodeId};

/// A source file, as it was compiled.
#[derive(Clone, Debug)]
pub struct File {
    /// As the editor names it: the artifacts hold no path, so that worktrees can share them.
    pub path: String,
    pub text: String,
}

/// Which part of a file a definition is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Definition {
    /// An index into the files.
    pub file: usize,
    /// Its first and last byte in the file, the last not included.
    pub start: u32,
    pub end: u32,
}

/// A line of a file. The first is 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Line {
    pub file: usize,
    pub line: u32,
}

/// Where an instruction comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub line: Line,
    /// In UTF-16 units, as DAP counts. The first is 1.
    pub column: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MapError {
    /// An id isn't from these stores.
    NoArtifact,
    /// The executable doesn't say where this function is.
    NoAddress(String),
    /// Two functions share an address.
    Overlap(String),
    /// A definition names a file, or a part of one, that isn't there.
    BadDefinition(String),
}

impl fmt::Display for MapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoArtifact => f.write_str("an artifact is not from these stores"),
            Self::NoAddress(name) => write!(f, "the executable has no address for `{name}`"),
            Self::Overlap(name) => write!(f, "`{name}` is where another function is"),
            Self::BadDefinition(name) => write!(f, "the source of `{name}` lies outside its file"),
        }
    }
}

impl std::error::Error for MapError {}

#[derive(Clone, Copy, Debug)]
struct Row {
    at: u64,
    len: u32,
    store: usize,
    id: ArtifactId,
}

/// Gives the byte that each node of a definition's text starts at. A mark names a node.
type Starts = fn(&str) -> Vec<u32>;

/// By the parser: a definition's tree has the same nodes when it is parsed alone.
fn starts(text: &str) -> Vec<u32> {
    let Ok(tree) = syntax::parse(text) else { return Vec::new() };
    (0..u32::try_from(tree.len()).unwrap_or(0)).map(|n| tree.span(NodeId(n)).start).collect()
}

/// What a breakpoint's line needs, made when the first is set.
#[derive(Debug)]
struct Index {
    /// For each definition, the functions that hold code of it: its own, and those it was inlined into.
    holders: Vec<Vec<usize>>,
    /// For each file, its definitions.
    in_file: Vec<Vec<usize>>,
}

/// The most instructions of a shared failure's call.
const SHARED_FAILURE: usize = 8;

/// The program as the debugger sees it: its functions by address, and their source.
#[derive(Debug)]
pub struct Program {
    stores: Vec<Arc<Artifacts>>,
    /// By address.
    rows: Vec<Row>,
    files: Vec<File>,
    /// Where each file's lines start.
    lines: Vec<OnceLock<Vec<u32>>>,
    definitions: Vec<Definition>,
    /// Where each definition's nodes start, from its first byte.
    nodes: Vec<OnceLock<Vec<u32>>>,
    starts: Starts,
    by_name: HashMap<String, usize>,
    index: OnceLock<Index>,
    /// The functions' names, made by the first step into a call.
    names: OnceLock<NameIndex>,
}

/// One function's artifact, and where it is before the system slides it.
#[derive(Clone, Copy)]
pub(super) struct Function<'a> {
    pub(super) index: usize,
    pub(super) at: u64,
    pub(super) code: Artifact<'a>,
    store: &'a Artifacts,
}

impl Function<'_> {
    pub(super) fn name(&self) -> &str {
        self.store.name(self.code.symbol)
    }

    /// The offset where the body starts: the frame is set up, and parameters are where they stay.
    pub(super) fn body(&self) -> u32 {
        self.code.prologue.map_or(0, |p| p.end)
    }

    pub(super) fn body_at(&self) -> u64 {
        self.at.wrapping_add(self.body().into())
    }

    /// Whether x29 is this function's own frame pointer at `offset`, and not its caller's.
    pub(super) fn has_frame(&self, offset: u32) -> bool {
        let after = self.code.prologue.is_some_and(|p| offset >= p.frame_at);
        after && !self.code.epilogues.iter().any(|e| (e.start..e.end).contains(&offset))
    }

    pub(super) fn word(&self, offset: u32) -> Option<u32> {
        let bytes = self.code.bytes.get(offset as usize..)?.first_chunk()?;
        Some(u32::from_le_bytes(*bytes))
    }

    /// The function that the call or tail call at `offset` names.
    pub(super) fn callee(&self, offset: u32) -> Option<SymbolId> {
        self.code.relocs.iter().find(|r| r.offset == offset).map(|r| r.target)
    }

    /// Whether the call at `offset` ends the program: it is one of the runtime's that say why.
    pub(super) fn never_returns(&self, offset: u32) -> bool {
        self.callee(offset).is_some_and(|s| self.store.name(s).starts_with(Rt::Panic.name()))
    }

    /// Whether what `mark` begins is the call that failed checks of several places share. The back end marks that with
    /// node 0, which says nothing about where one is (docs/codegen.md).
    fn is_shared_failure(&self, mark: &SourceMark) -> bool {
        // The place and the name are put in registers before the call, and nothing else.
        let near = (mark.code..).step_by(4).take(SHARED_FAILURE);
        let mut flows = near.map_while(|offset| Some((offset, flow(self.word(offset)?)))).skip_while(|(_, flow)| *flow == Flow::Next);
        mark.source == 0 && mark.code >= self.body() && matches!(flows.next(), Some((at, Flow::Call)) if self.never_returns(at))
    }

    fn marks(&self) -> &[SourceMark] {
        self.code.source_map
    }
}

impl Program {
    /// `ids` are the artifacts that were linked, data included. `definitions` has the source of each symbol that has
    /// one, by name; code without it, such as the runtime's, is never stopped in. `place` gives a function's address
    /// in the executable, before the system slides it: after a patch, where the code is now, not the branch to it.
    pub fn new(
        stores: Vec<Arc<Artifacts>>,
        ids: &[ArtifactId],
        files: Vec<File>,
        definitions: impl IntoIterator<Item = (String, Definition)>,
        mut place: impl FnMut(&str) -> Option<u64>,
    ) -> Result<Self, MapError> {
        let mut rows = Vec::with_capacity(ids.len());
        for id in ids {
            let (store, code) = stores.iter().enumerate().find_map(|(i, s)| Some((i, s.get(*id)?))).ok_or(MapError::NoArtifact)?;
            if code.kind == ArtifactKind::Code {
                let name = stores.get(store).map_or("?", |s| s.name(code.symbol));
                let at = place(name).ok_or_else(|| MapError::NoAddress(name.to_string()))?;
                rows.push(Row { at, len: u32::try_from(code.bytes.len()).unwrap_or(u32::MAX), store, id: *id });
            }
        }
        rows.sort_unstable_by_key(|r| r.at);
        let (mut all, mut by_name) = (Vec::new(), HashMap::new());
        for (name, d) in definitions {
            let size = files.get(d.file).map(|f| f.text.len());
            if d.start > d.end || size.is_none_or(|size| d.end as usize > size) {
                return Err(MapError::BadDefinition(name));
            }
            by_name.insert(name, all.len());
            all.push(d);
        }
        let lines = files.iter().map(|_| OnceLock::new()).collect();
        let nodes = all.iter().map(|_| OnceLock::new()).collect();
        let (index, names) = (OnceLock::new(), OnceLock::new());
        let program = Self { stores, rows, files, lines, definitions: all, nodes, starts, by_name, index, names };
        let overlap = program.rows.windows(2).position(|w| matches!(w, [a, b] if a.at.saturating_add(a.len.into()) > b.at));
        match overlap.and_then(|i| program.function(i.saturating_add(1))) {
            Some(f) => Err(MapError::Overlap(f.name().to_string())),
            None => Ok(program),
        }
    }

    /// For programs whose text isn't rok's, such as a test's: `starts` gives the byte in a definition's text that each
    /// number in a mark stands for.
    #[must_use]
    pub fn with_starts(mut self, starts: fn(&str) -> Vec<u32>) -> Self {
        self.starts = starts;
        self
    }

    pub fn files(&self) -> &[File] {
        &self.files
    }

    pub(super) fn function(&self, index: usize) -> Option<Function<'_>> {
        let row = self.rows.get(index)?;
        let store = self.stores.get(row.store)?;
        Some(Function { index, at: row.at, code: store.get(row.id)?, store })
    }

    /// The function at an address, and the offset in it.
    pub(super) fn find(&self, at: u64) -> Option<(Function<'_>, u32)> {
        let index = self.rows.partition_point(|r| r.at <= at).checked_sub(1)?;
        let row = self.rows.get(index)?;
        let offset = u32::try_from(at.checked_sub(row.at)?).ok().filter(|o| *o < row.len)?;
        Some((self.function(index)?, offset))
    }

    /// The function a symbol of `from`'s store names. It may be another store's.
    pub(super) fn callee(&self, from: &Function<'_>, symbol: SymbolId) -> Option<Function<'_>> {
        let name = from.store.name(symbol);
        let names = self.names.get_or_init(|| {
            let mut names = NameIndex::with_room(self.rows.len());
            for f in (0..self.rows.len()).filter_map(|i| self.function(i)) {
                names.insert(hash_name(f.name().as_bytes()), u32::try_from(f.index).unwrap_or(u32::MAX));
            }
            names
        });
        let is = |i: u32| self.function(i as usize).is_some_and(|f| f.name() == name);
        self.function(names.find(hash_name(name.as_bytes()), is)? as usize)
    }

    fn definition(&self, from: &Function<'_>, of: SymbolId) -> Option<usize> {
        self.by_name.get(from.store.name(of)).copied()
    }

    /// Whether the debugger goes into it: its own text is there. Its body may still start with inlined code whose text
    /// isn't.
    pub(super) fn has_source(&self, f: &Function<'_>) -> bool {
        !f.marks().is_empty() && self.definition(f, f.code.symbol).is_some()
    }

    /// The line of the instruction at `offset`, for a step or a breakpoint. `None` if it is of no line.
    pub(super) fn line(&self, f: &Function<'_>, offset: u32) -> Option<Line> {
        self.stretch(f, offset).0
    }

    /// The line of the instruction at `offset`, and the offset where another mark takes over.
    pub(super) fn stretch(&self, f: &Function<'_>, offset: u32) -> (Option<Line>, u32) {
        let next = f.marks().partition_point(|m| m.code <= offset);
        let end = f.marks().get(next).map_or(u32::MAX, |m| m.code);
        let mark = next.checked_sub(1).and_then(|i| f.marks().get(i));
        (mark.filter(|m| !f.is_shared_failure(m)).and_then(|m| Some(self.in_file(f, m)?.0)), end)
    }

    /// What to show for the instruction at `offset`. For the call that failed checks share, that is where the definition
    /// starts.
    pub(super) fn place(&self, f: &Function<'_>, offset: u32) -> Option<Place> {
        let mark = f.marks().partition_point(|m| m.code <= offset).checked_sub(1).and_then(|i| f.marks().get(i))?;
        let (line, at) = self.in_file(f, mark)?;
        let start = *self.lines_of(line.file).get((line.line as usize).checked_sub(1)?)?;
        let before = self.files.get(line.file)?.text.get(start as usize..at as usize)?;
        let column = u32::try_from(before.encode_utf16().count()).ok()?.checked_add(1)?;
        Some(Place { line, column })
    }

    /// A mark's line, and its byte in the file.
    fn in_file(&self, f: &Function<'_>, mark: &SourceMark) -> Option<(Line, u32)> {
        let definition = self.definition(f, mark.of)?;
        let d = self.definitions.get(definition)?;
        let starts = self.nodes.get(definition)?.get_or_init(|| {
            let text = self.files.get(d.file).and_then(|f| f.text.get(d.start as usize..d.end as usize));
            text.map_or_default(self.starts)
        });
        let at = d.start.checked_add(*starts.get(mark.source as usize)?).filter(|at| *at <= d.end)?;
        Some((Line { file: d.file, line: self.line_of(d.file, at)? }, at))
    }

    fn line_of(&self, file: usize, at: u32) -> Option<u32> {
        u32::try_from(self.lines_of(file).partition_point(|start| *start <= at)).ok()
    }

    fn lines_of(&self, file: usize) -> &[u32] {
        let (Some(lines), Some(f)) = (self.lines.get(file), self.files.get(file)) else { return &[] };
        lines.get_or_init(|| {
            let after = f.text.bytes().zip(1..).filter(|(b, _)| *b == b'\n').map(|(_, next)| next);
            std::iter::once(0).chain(after).collect()
        })
    }

    fn index(&self) -> &Index {
        self.index.get_or_init(|| {
            let mut index = Index { holders: vec![Vec::new(); self.definitions.len()], in_file: vec![Vec::new(); self.files.len()] };
            for (i, d) in self.definitions.iter().enumerate() {
                if let Some(all) = index.in_file.get_mut(d.file) {
                    all.push(i);
                }
            }
            for f in (0..self.rows.len()).filter_map(|i| self.function(i)) {
                let mut before = None;
                for mark in f.marks() {
                    if before.replace(mark.of) == Some(mark.of) {
                        continue;
                    }
                    let holders = self.definition(&f, mark.of).and_then(|d| index.holders.get_mut(d));
                    if let Some(holders) = holders.filter(|h| h.last() != Some(&f.index)) {
                        holders.push(f.index);
                    }
                }
            }
            index
        })
    }

    /// Where a breakpoint on this line stops: the first line from it on that has code, in the definition it is in,
    /// and the addresses. A function has one address for a line of its own, the lowest, and one for each place
    /// where another's line was inlined into it.
    pub(super) fn addresses(&self, asked: Line) -> Option<(Line, Vec<u64>)> {
        let lines = self.lines_of(asked.file);
        let start = *lines.get((asked.line as usize).checked_sub(1)?)?;
        let end = lines.get(asked.line as usize).copied().unwrap_or(u32::MAX);
        let index = self.index();
        let mut found: Option<Line> = None;
        let mut at = Vec::new();
        for definition in index.in_file.get(asked.file)? {
            if self.definitions.get(*definition).is_some_and(|d| d.start < end && d.end > start) {
                for f in index.holders.get(*definition)?.iter().filter_map(|i| self.function(*i)) {
                    self.addresses_in(&f, *definition, asked, &mut found, &mut at);
                }
            }
        }
        at.sort_unstable();
        at.dedup();
        found.map(|line| (line, at))
    }

    /// Adds `f`'s addresses for the best line so far, or starts over with a better one.
    fn addresses_in(&self, f: &Function<'_>, definition: usize, asked: Line, found: &mut Option<Line>, at: &mut Vec<u64>) {
        let own = self.definition(f, f.code.symbol) == Some(definition);
        // Whether this stretch of the definition's code, or the function if it is its own, has given an address.
        let (mut given, mut inside) = (None, false);
        for (i, mark) in f.marks().iter().enumerate() {
            let end = f.marks().get(i.saturating_add(1)).map_or(f.code.bytes.len(), |m| m.code as usize);
            if self.definition(f, mark.of) != Some(definition) {
                inside = false;
                continue;
            }
            if !std::mem::replace(&mut inside, true) && !own {
                given = None;
            }
            if end <= mark.code as usize || f.is_shared_failure(mark) {
                continue;
            }
            let Some((line, _)) = self.in_file(f, mark).filter(|(l, _)| *l >= asked) else { continue };
            if found.is_none_or(|best| line < best) {
                *found = Some(line);
                at.clear();
                given = None;
            }
            if *found == Some(line) && given != Some(line) {
                given = Some(line);
                at.push(f.at.wrapping_add(mark.code.max(f.body()).into()));
            }
        }
    }
}
