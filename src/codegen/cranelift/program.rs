//! A whole program's executable for x86-64 Linux: its functions compiled on several threads, the runtime, and rok's
//! ELF writer. The bytes are the same on any number of threads.

use std::sync::atomic::{AtomicUsize, Ordering};

use super::{Cranelift, Error, Made, X86_64_LINUX};
use crate::artifact::{ArtifactId, Artifacts, Origin};
use crate::codegen::arm64::runtime::{Rt, Used};
use crate::link::{LinkError, Options, elf};
use crate::mir::Body;
use crate::query::DefId;

/// Why there is no executable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failed {
    /// These functions have no code, in the order they were given.
    Functions(Vec<(DefId, Error)>),
    /// The back end or the runtime couldn't be made: a mistake in rok.
    Runtime(Error),
    Link(LinkError),
}

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Functions(all) => match all.first() {
                Some((_, e)) if all.len() == 1 => e.fmt(f),
                Some((_, e)) => write!(f, "{e}, and {} more functions have no code", all.len() - 1),
                None => f.write_str("a function has no code"),
            },
            Self::Runtime(e) => write!(f, "the runtime: {e}"),
            Self::Link(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for Failed {}

/// One thread's store, and what it made of each function it took, by the function's place in the list.
type Compiled = (Artifacts, Vec<(usize, Result<Made, Error>)>);

/// What makes a program.
#[derive(Clone, Copy)]
pub struct Parts<'a> {
    /// Every function, in the order they go into the file: the bytes depend on it, so give one that doesn't depend on
    /// the order the program was read in.
    pub functions: &'a [(DefId, &'a Body)],
    /// The symbol of each function, as a call names it.
    pub name: &'a (dyn Fn(DefId) -> String + Sync),
    pub main: DefId,
    /// `main` returns a number, which the program exits with, and this is the node of `main` that the program stops at
    /// if it can't be an exit code. Else `main` returns nothing.
    pub number: Option<u32>,
}

/// Compiles the functions on up to `threads` threads, each with a store of its own, adds the runtime and links them.
/// Which thread compiles what changes nothing in the bytes. Each function's constants follow it in the file.
pub fn executable(parts: Parts<'_>, threads: usize) -> Result<Vec<u8>, Failed> {
    let threads = threads.clamp(1, parts.functions.len().max(1));
    let next = AtomicUsize::new(0);
    let work = || -> Result<Compiled, Error> {
        let mut store = Artifacts::new(X86_64_LINUX);
        let mut back = Cranelift::new(&store)?;
        let mut made = Vec::new();
        let symbols = &mut |store: &mut Artifacts, def: DefId| store.intern(&(parts.name)(def), Origin::Rok);
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            let Some(&(def, body)) = parts.functions.get(i) else { break };
            made.push((i, back.function(&mut store, symbols, def, body)));
        }
        Ok((store, made))
    };
    let done: Vec<_> = std::thread::scope(|scope| {
        let others: Vec<_> = (1..threads).map(|_| scope.spawn(work)).collect();
        let mut done = vec![work()];
        // A thread that panicked is a mistake in rok, and its panic goes on here.
        done.extend(others.into_iter().map(|t| t.join().unwrap_or_else(|e| std::panic::resume_unwind(e))));
        done
    });
    let done = done.into_iter().collect::<Result<Vec<_>, _>>().map_err(Failed::Runtime)?;

    // Each function's artifacts, by its place in the list.
    let mut placed: Vec<Option<(usize, Made)>> = vec![None; parts.functions.len()];
    let mut failed = Vec::new();
    for (store, (_, made)) in done.iter().enumerate() {
        for (i, result) in made {
            match result {
                Ok(made) => placed[*i] = Some((store, made.clone())),
                Err(e) => failed.push((*i, e.clone())),
            }
        }
    }
    if !failed.is_empty() {
        failed.sort_by_key(|&(i, _)| i);
        return Err(Failed::Functions(failed.into_iter().map(|(i, e)| (parts.functions[i].0, e)).collect()));
    }
    let mut ids: Vec<ArtifactId> = Vec::new();
    let mut used = Used::default();
    for (store, made) in placed.into_iter().flatten() {
        let artifacts = &done[store].0;
        if let Some(code) = artifacts.get(made.id) {
            used = used.and(Rt::ALL.into_iter().filter(|rt| code.calls().any(|s| artifacts.name(s) == rt.name())).collect());
        }
        ids.push(made.id);
        ids.extend(made.constants);
    }

    let mut runtime = Artifacts::new(X86_64_LINUX);
    let mut back = Cranelift::new(&runtime).map_err(Failed::Runtime)?;
    let main = runtime.intern(&(parts.name)(parts.main), Origin::Rok).map_err(|e| Failed::Runtime(e.into()))?;
    ids.extend(back.runtime(&mut runtime, main, parts.number, used).map_err(Failed::Runtime)?);
    let entry = runtime.intern(Rt::Start.name(), Origin::Rok).map_err(|e| Failed::Runtime(e.into()))?;
    let mut stores: Vec<&Artifacts> = done.iter().map(|(store, _)| store).collect();
    stores.push(&runtime);
    // `rok build` always links everything, so room for a patch would only make each program larger.
    let options = Options { entry, identifier: "", spare: 0, threads };
    elf::link(&stores, &ids, &options).map(|(bytes, _)| bytes).map_err(Failed::Link)
}
