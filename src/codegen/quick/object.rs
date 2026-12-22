//! A function's code by itself, as a query's result: what it refers to is a definition, a function of the runtime or a
//! string, and not a symbol, which means something in one store only. Its bytes are the same wherever it is made.

use super::{Error, Quick, Symbols};
use crate::artifact::{
    Artifact, ArtifactError, ArtifactId, ArtifactKind, Artifacts, Epilogue, Origin, Prologue, Reloc, RelocKind, SourceMark,
};
use crate::codegen::arm64::runtime::{Rt, Used};
use crate::mir::{Body, Callee};
use crate::query::DefId;

/// What a relocation refers to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refers {
    Def(DefId),
    Runtime(Rt),
    /// One of the function's strings.
    Text(u32),
}

/// The artifact of one function, and what else it needs. Its fields are those of [`Artifact`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Object {
    def: DefId,
    bytes: Box<[u8]>,
    relocs: Box<[(u32, RelocKind, i32, Refers)]>,
    /// Offsets in the code, and nodes of the definition's tree.
    marks: Box<[(u32, u32)]>,
    prologue: Prologue,
    epilogues: Box<[Epilogue]>,
    frame_size: u32,
    calls_indirectly: bool,
    strings: Box<[Box<str>]>,
}

impl Object {
    /// Makes a function's code. The store is only for the work: it may be used again and again. A definition's name is in the
    /// code too, for the messages of failed checks.
    pub fn new(quick: &mut Quick, store: &mut Artifacts, symbols: Symbols<'_>, def: DefId, body: &Body) -> Result<Self, Error> {
        let id = quick.function(store, symbols, def, body)?;
        let mut known = Vec::new();
        for (i, text) in (0..).zip(&body.strings) {
            known.push((store.constant(text.as_bytes(), 1)?.0, Refers::Text(i)));
        }
        for def in body.callees.iter().filter_map(Callee::def).chain([def]) {
            known.push((symbols(store, def)?, Refers::Def(def)));
        }
        let missing = || Error::from(ArtifactError::NotHere);
        let a = store.get(id).ok_or_else(missing)?;
        let known = |s| known.iter().find(|k| k.0 == s).map(|k| k.1).or_else(|| quick.runtime(s).map(Refers::Runtime));
        let refers = |r: &Reloc| Some((r.offset, r.kind, r.addend, known(r.target)?));
        Ok(Self {
            def,
            bytes: a.bytes.into(),
            relocs: a.relocs.iter().map(refers).collect::<Option<_>>().ok_or_else(missing)?,
            marks: a.source_map.iter().map(|m| (m.code, m.source)).collect(),
            prologue: a.prologue.ok_or_else(missing)?,
            epilogues: a.epilogues.into(),
            frame_size: a.frame_size,
            calls_indirectly: a.calls_indirectly,
            strings: body.strings.as_slice().into(),
        })
    }

    /// Adds it and its strings to a store.
    pub fn add_to(&self, store: &mut Artifacts, symbols: Symbols<'_>) -> Result<ArtifactId, Error> {
        let symbol = symbols(store, self.def)?;
        let texts = self.strings.iter().map(|s| Ok(store.constant(s.as_bytes(), 1)?.0)).collect::<Result<Vec<_>, ArtifactError>>()?;
        let mut relocs = Vec::with_capacity(self.relocs.len());
        for &(offset, kind, addend, refers) in &self.relocs {
            let target = match refers {
                Refers::Def(def) => symbols(store, def)?,
                Refers::Runtime(rt) => store.intern(rt.name(), Origin::Rok)?,
                Refers::Text(i) => *texts.get(i as usize).ok_or(ArtifactError::NotHere)?,
            };
            relocs.push(Reloc { offset, kind, target, addend });
        }
        let source_map: Vec<_> = self.marks.iter().map(|&(code, source)| SourceMark { code, source, of: symbol }).collect();
        Ok(store.push(Artifact {
            symbol,
            kind: ArtifactKind::Code,
            align: 4,
            bytes: &self.bytes,
            relocs: &relocs,
            bindings: &[],
            source_map: &source_map,
            prologue: Some(self.prologue),
            epilogues: &self.epilogues,
            frame_size: self.frame_size,
            calls_indirectly: self.calls_indirectly,
        })?)
    }

    pub fn def(&self) -> DefId {
        self.def
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// What it refers to, once for each place that does.
    pub fn refers(&self) -> impl Iterator<Item = Refers> {
        self.relocs.iter().map(|r| r.3)
    }

    /// The runtime's functions it calls: a program needs those of all its functions, for `runtime::add_to`.
    pub fn used(&self) -> Used {
        self.refers().filter_map(|r| if let Refers::Runtime(rt) = r { Some(rt) } else { None }).collect()
    }

    /// Its bytes for a store of results; `put` writes a definition by its name.
    pub(crate) fn encode(&self, put: &dyn Fn(DefId, &mut Vec<u8>)) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.bytes.len() + 16 * self.relocs.len() + 8 * self.marks.len() + 128);
        let number = |out: &mut Vec<u8>, n: u32| out.extend_from_slice(&n.to_le_bytes());
        let len = |out: &mut Vec<u8>, n: usize| number(out, u32::try_from(n).unwrap_or(u32::MAX));
        put(self.def, &mut out);
        len(&mut out, self.bytes.len());
        out.extend_from_slice(&self.bytes);
        len(&mut out, self.relocs.len());
        for &(offset, kind, addend, refers) in &self.relocs {
            number(&mut out, offset);
            out.push(match kind {
                RelocKind::Call => 0,
                RelocKind::Page => 1,
                RelocKind::PageOffset => 2,
                RelocKind::PointerPage => 3,
                RelocKind::PointerPageOffset => 4,
                RelocKind::PcRel32 => 5,
            });
            number(&mut out, addend.cast_unsigned());
            match refers {
                Refers::Def(def) => {
                    out.push(0);
                    put(def, &mut out);
                }
                Refers::Runtime(rt) => out.extend([1, rt as u8]),
                Refers::Text(i) => {
                    out.push(2);
                    number(&mut out, i);
                }
            }
        }
        len(&mut out, self.marks.len());
        for m in &self.marks {
            number(&mut out, m.0);
            number(&mut out, m.1);
        }
        let Prologue { frame_at, end, saved } = self.prologue;
        for n in [frame_at, end, saved.into(), self.frame_size, self.calls_indirectly.into()] {
            number(&mut out, n);
        }
        len(&mut out, self.epilogues.len());
        for e in &self.epilogues {
            number(&mut out, e.start);
            number(&mut out, e.end);
        }
        len(&mut out, self.strings.len());
        for s in &self.strings {
            len(&mut out, s.len());
            out.extend_from_slice(s.as_bytes());
        }
        out
    }

    /// Reads what `encode` wrote, and nothing else. `take` reads a definition. Whether the parts fit together is for
    /// `Artifacts::push` to say.
    pub(crate) fn decode(bytes: &[u8], take: &dyn Fn(&mut &[u8]) -> Option<DefId>) -> Option<Self> {
        let from = &mut { bytes };
        let def = take(from)?;
        let n = number(from)? as usize;
        let object = Self {
            def,
            bytes: some(from, n)?.into(),
            relocs: list(from, |from| {
                let offset = number(from)?;
                let kind = match byte(from)? {
                    0 => RelocKind::Call,
                    1 => RelocKind::Page,
                    2 => RelocKind::PageOffset,
                    3 => RelocKind::PointerPage,
                    4 => RelocKind::PointerPageOffset,
                    5 => RelocKind::PcRel32,
                    _ => return None,
                };
                let addend = number(from)?.cast_signed();
                let refers = match byte(from)? {
                    0 => Refers::Def(take(from)?),
                    1 => Refers::Runtime(*Rt::ALL.get(usize::from(byte(from)?))?),
                    2 => Refers::Text(number(from)?),
                    _ => return None,
                };
                Some((offset, kind, addend, refers))
            })?,
            marks: list(from, |from| Some((number(from)?, number(from)?)))?,
            prologue: Prologue { frame_at: number(from)?, end: number(from)?, saved: u16::try_from(number(from)?).ok()? },
            frame_size: number(from)?,
            calls_indirectly: match number(from)? {
                0 => false,
                1 => true,
                _ => return None,
            },
            epilogues: list(from, |from| Some(Epilogue { start: number(from)?, end: number(from)? }))?,
            strings: list(from, |from| {
                let n = number(from)? as usize;
                std::str::from_utf8(some(from, n)?).ok().map(Into::into)
            })?,
        };
        from.is_empty().then_some(object)
    }
}

/// The next bytes.
fn some<'b>(from: &mut &'b [u8], n: usize) -> Option<&'b [u8]> {
    let (head, rest) = from.split_at_checked(n)?;
    *from = rest;
    Some(head)
}

fn number(from: &mut &[u8]) -> Option<u32> {
    Some(u32::from_le_bytes(some(from, 4)?.try_into().ok()?))
}

fn byte(from: &mut &[u8]) -> Option<u8> {
    some(from, 1)?.first().copied()
}

/// As many as it says there are, which reads at least a byte for each.
fn list<T>(from: &mut &[u8], mut one: impl FnMut(&mut &[u8]) -> Option<T>) -> Option<Box<[T]>> {
    (0..number(from)?).map(|_| one(from)).collect()
}
