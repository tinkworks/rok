//! `cranelift`: optimized machine code from MIR for release builds (#115), x86-64 for now. docs/cranelift.md says what
//! it makes, how it differs from `quick`, and what the artifact can't hold yet.
//!
//! - `shape` is how values are kept and how functions call each other;
//! - `emit` walks the body once, forward, and flattens its regions into Cranelift's blocks;
//! - `place` turns places into addresses, and moves what is no value;
//! - `number` is arithmetic, conversions and the checks that stop the program.
//!
//! What is made depends on the body, the names of the function and of what it calls, and the target.

mod emit;
mod number;
mod place;
mod shape;
#[cfg(test)]
mod tests;

use std::fmt;

use cranelift_codegen::binemit::Reloc as Kind;
use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir::{ExternalName, Function, UserExternalName, UserFuncName};
use cranelift_codegen::isa::unwind::UnwindInst;
use cranelift_codegen::isa::{self, OwnedTargetIsa};
use cranelift_codegen::settings::{self, Configurable as _};
use cranelift_codegen::{CodegenError, Context, MachReloc, RelocTarget};
use cranelift_frontend::FunctionBuilderContext;

use super::quick::Symbols;
use crate::artifact::{Artifact, ArtifactError, ArtifactId, ArtifactKind, Artifacts, Prologue, Reloc, RelocKind, SourceMark, SymbolId};
use crate::mir::{Body, Layouts};
use crate::query::DefId;
use crate::target::{Arch, Environment, Features, ObjectFormat, Os, Target, Version};

/// x86-64 Linux, which `target.rs` has no constant for yet. The processor's baseline is Cranelift's: SSE2 and nothing
/// that came later. Which features a release build may assume is the owner's choice (docs/cranelift.md).
pub const X86_64_LINUX: Target = Target {
    arch: Arch::X86_64,
    os: Os::Linux,
    environment: Environment::Device,
    min_os: Version { major: 0, minor: 0, patch: 0 },
    sdk: Version { major: 0, minor: 0, patch: 0 },
    page_size: 0x1000,
    format: ObjectFormat::Elf,
    features: Features::BASELINE,
};

/// Why a function has no code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The body has something this back end can't emit yet.
    Unsupported(&'static str),
    /// A type is larger than the address space.
    TooLarge,
    /// The locals kept in memory need more than a frame may hold: Cranelift's limit, 1 GiB on x86-64.
    FrameTooLarge,
    /// It has a `debug`, which no release build may have (the owner's decision, docs/capabilities.md).
    Debug,
    /// Cranelift refused what it was given: a mistake in this back end.
    Cranelift(String),
    Artifact(ArtifactError),
}

impl From<ArtifactError> for Error {
    fn from(e: ArtifactError) -> Self {
        Self::Artifact(e)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(what) => write!(f, "the Cranelift back end can't make code for {what} yet"),
            Self::TooLarge => f.write_str("a type is too large for the address space"),
            Self::FrameTooLarge => f.write_str("a function's frame is too large: its locals need more than 1 GiB of stack"),
            Self::Debug => f.write_str("a release build can't have a `debug`: remove it"),
            Self::Cranelift(e) => write!(f, "Cranelift refused the code made for it, which is a mistake in this back end: {e}"),
            Self::Artifact(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for Error {}

/// A place in a function that refers to data by its distance: on x86-64, a 32-bit field that is the symbol's address
/// plus `addend`, minus the field's own. `Artifact` has no relocation of this kind yet (docs/cranelift.md), so it is
/// given beside the artifact. Strings and the names in the messages of failed checks are reached this way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DataRef {
    /// From the function's first byte.
    pub offset: u32,
    pub target: SymbolId,
    pub addend: i32,
}

/// What `Cranelift::function` made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Made {
    pub id: ArtifactId,
    /// What the artifact can't hold yet.
    pub data: Vec<DataRef>,
}

/// The back end for one store of artifacts. Each thread has its own. Its buffers grow to the largest function and stay.
pub struct Cranelift {
    isa: OwnedTargetIsa,
    ctx: Context,
    builder: FunctionBuilderContext,
}

impl fmt::Debug for Cranelift {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Cranelift").field("isa", &self.isa.triple()).finish_non_exhaustive()
    }
}

impl Cranelift {
    pub fn new(store: &Artifacts) -> Result<Self, Error> {
        let target = store.target();
        if (target.arch, target.os) != (Arch::X86_64, Os::Linux) {
            return Err(Error::Unsupported("this target"));
        }
        let mut flags = settings::builder();
        let set = [
            ("opt_level", "speed"),
            // `Artifact` says that every function has a frame.
            ("preserve_frame_pointers", "true"),
            // Where the prologue ends and how large the frame is come from it.
            ("unwind_info", "true"),
            // link.md: a frame larger than a page touches each page.
            ("enable_probestack", "true"),
            ("probestack_strategy", "inline"),
            ("enable_verifier", if cfg!(debug_assertions) { "true" } else { "false" }),
        ];
        for (name, value) in set {
            flags.set(name, value).map_err(|e| Error::Cranelift(e.to_string()))?;
        }
        let isa = isa::lookup_by_name("x86_64-unknown-linux-gnu")
            .map_err(|e| Error::Cranelift(e.to_string()))?
            .finish(settings::Flags::new(flags))
            .map_err(|e| Error::Cranelift(e.to_string()))?;
        Ok(Self { isa, ctx: Context::new(), builder: FunctionBuilderContext::new() })
    }

    /// Makes the code of `def`, whose body is valid, and adds it and its constants to the store.
    ///
    /// A source mark holds the number of a node of the definition's tree, as the MIR does.
    pub fn function(&mut self, store: &mut Artifacts, symbols: Symbols<'_>, def: DefId, body: &Body) -> Result<Made, Error> {
        shape::supported(&body.types)?;
        let layouts = Layouts::new(body, store.target()).ok_or(Error::TooLarge)?;
        let own = symbols(store, def)?;
        // External names are numbers in Cranelift; these are their symbols.
        let mut names = Vec::new();
        self.ctx.clear();
        self.ctx.func = Function::with_name_signature(
            UserFuncName::user(0, def.0),
            cranelift_codegen::ir::Signature::new(self.isa.default_call_conv()),
        );
        emit::Emit::run(&mut self.ctx.func, &mut self.builder, &*self.isa, store, symbols, body, &layouts, own, &mut names)?;
        self.ctx.compile(&*self.isa, &mut ControlPlane::default()).map_err(|e| match e.inner {
            // Without inlining, what exceeds a limit of Cranelift's is the frame: its slots, spills, or the arguments
            // and results passed on the stack.
            CodegenError::ImplLimitExceeded => Error::FrameTooLarge,
            other => Error::Cranelift(format!("{other:?}")),
        })?;
        let (func, code) = (&self.ctx.func, self.ctx.compiled_code().ok_or(Error::Cranelift("no code".into()))?);
        let bytes = code.code_buffer();
        let len = u32::try_from(bytes.len()).map_err(|_| ArtifactError::TooLarge)?;

        let (mut relocs, mut data) = (Vec::new(), Vec::new());
        for r in code.buffer.relocs() {
            reloc(r, func, &names, &mut relocs, &mut data)?;
        }
        let mut marks: Vec<SourceMark> = Vec::new();
        for m in code.buffer.get_srclocs_sorted() {
            let loc = if m.loc.is_rel() { m.loc.as_rel().expand(func.params.base_srcloc()) } else { m.loc.as_abs() };
            if loc.is_default() || m.start >= m.end || marks.last().is_some_and(|last| last.source == loc.bits()) {
                continue;
            }
            marks.push(SourceMark { code: m.start, source: loc.bits(), of: own });
        }
        let (prologue, frame_size) = frame(code.buffer.unwind_info(), len)?;
        let align = self.isa.function_alignment();
        let id = store.push(Artifact {
            symbol: own,
            kind: ArtifactKind::Code,
            align: align.preferred.max(align.minimum).max(1),
            bytes,
            relocs: &relocs,
            bindings: &[],
            source_map: &marks,
            prologue: Some(prologue),
            // Cranelift doesn't say where they are (docs/cranelift.md).
            epilogues: &[],
            frame_size,
            calls_indirectly: false,
        })?;
        Ok(Made { id, data })
    }
}

/// A relocation of Cranelift's as the artifact's, or beside it.
fn reloc(r: &MachReloc, func: &Function, names: &[SymbolId], relocs: &mut Vec<Reloc>, data: &mut Vec<DataRef>) -> Result<(), Error> {
    let RelocTarget::ExternalName(ExternalName::User(name)) = &r.target else {
        return Err(Error::Unsupported("a relocation to something that has no symbol"));
    };
    // Each name is declared with the index of its symbol (`Emit::name_of`).
    let index = func.params.user_named_funcs().get(*name).map_or(usize::MAX, |n| n.index as usize);
    let target = *names.get(index).ok_or(Error::Unsupported("a relocation to an unknown name"))?;
    match (r.kind, r.addend) {
        // The field of a `call`, which counts from its own end: the artifact's `Call`, with nothing added.
        (Kind::X86CallPCRel4 | Kind::X86CallPLTRel4, -4) => {
            relocs.push(Reloc { offset: r.offset, kind: RelocKind::Call, target, addend: 0 });
        }
        (Kind::X86PCRel4, addend) => {
            let addend = i32::try_from(addend).map_err(|_| Error::Unsupported("an addend this large"))?;
            data.push(DataRef { offset: r.offset, target, addend });
        }
        _ => return Err(Error::Unsupported("a relocation of this kind")),
    }
    Ok(())
}

/// The prologue and the frame's size, from what the unwinder is told: `push rbp` and `mov rbp, rsp` give the record,
/// whatever is allocated below it, and saved registers lie in that.
fn frame(unwind: &[(u32, UnwindInst)], len: u32) -> Result<(Prologue, u32), Error> {
    let (mut frame_at, mut end, mut size) = (None, 0, 0u32);
    for &(at, ref inst) in unwind {
        end = end.max(at);
        match *inst {
            UnwindInst::DefineNewFrame { offset_upward_to_caller_sp, .. } => {
                frame_at = Some(at);
                size = size.saturating_add(offset_upward_to_caller_sp);
            }
            UnwindInst::StackAlloc { size: more } => size = size.saturating_add(more),
            _ => {}
        }
    }
    let frame_at = frame_at.filter(|&at| at > 0 && at <= len).ok_or(Error::Unsupported("a function without a frame pointer"))?;
    // The return address and the caller's rbp: what the record is on x86-64.
    let size = size.max(16).next_multiple_of(16);
    // `saved` has no meaning for x86-64 yet (docs/cranelift.md).
    Ok((Prologue { frame_at, end: end.max(frame_at), saved: 0 }, size))
}

/// The external name of the symbol at `index` of the function's list.
fn external(index: usize) -> UserExternalName {
    UserExternalName::new(0, u32::try_from(index).unwrap_or(u32::MAX))
}
